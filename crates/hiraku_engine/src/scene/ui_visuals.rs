//! Mount-owned fades and inherited visual modulation, independent of story VM execution.
use crate::scene::{OverlayUiState, PickingInteraction, ScreenUiRoot, ScreenUiState, ScriptResponse, ScriptResponseMessage};
use bevy::prelude::*;

#[derive(Component)]
pub(crate) struct HoverBrightness(pub(crate) f32);

#[derive(Component)]
pub(crate) struct ScreenFade {
    duration: std::time::Duration,
    // Exact progress units: initially nanoseconds, refined on a duration override
    // so even a fractional-nanosecond reversal preserves its position.
    progress: u128,
    extent: u128,
    alpha: f32,
}
impl ScreenFade {
    pub(crate) fn new(duration: std::time::Duration) -> Self {
        Self {
            duration,
            progress: 0,
            extent: duration.as_nanos().max(1),
            alpha: 0.0,
        }
    }
    pub(crate) fn closing(duration: std::time::Duration) -> Self {
        let mut fade = Self::new(duration);
        fade.progress = fade.extent;
        fade.alpha = 1.0;
        fade
    }
    pub(crate) fn dismiss(&mut self, duration: std::time::Duration) {
        if !duration.is_zero() {
            let (mut a, mut b) = (self.extent, duration.as_nanos());
            while b != 0 {
                (a, b) = (b, a % b);
            }
            let factor = duration.as_nanos() / a;
            self.progress *= factor;
            self.extent *= factor;
        }
        self.duration = duration;
    }
    pub(crate) fn entered(&self) -> bool { self.progress == self.extent }
    fn advance(&mut self, delta: std::time::Duration, closing: bool) -> bool {
        let step = if self.duration.is_zero() {
            self.extent
        } else {
            delta.min(self.duration).as_nanos() * (self.extent / self.duration.as_nanos())
        };
        self.progress = if closing {
            self.progress.saturating_sub(step)
        } else {
            self.progress.saturating_add(step).min(self.extent)
        };
        self.alpha = (self.progress as f64 / self.extent as f64) as f32;
        closing && self.progress == 0
    }
}
#[derive(Component)]
pub(crate) struct FadeResult {
    pub(crate) value: crate::script::ui::UiPayload,
    pub(crate) complete: bool,
    pub(crate) choice: Option<i64>,
}

#[derive(Component)]
pub(crate) struct ClosingOverlay;

#[derive(Component)]
pub(crate) struct ContentTransition {
    pub(crate) previous: Vec<Entity>,
    pub(crate) images: Vec<Handle<Image>>,
}

pub(crate) fn finish(
    commands: &mut Commands,
    screen: &mut ScreenUiState,
    responses: &mut MessageWriter<ScriptResponseMessage>,
    value: crate::script::ui::UiPayload,
    complete: bool,
    choice: Option<i64>,
    retain_for_handoff: bool,
) {
    loop {
        let request = screen.waiting.take();
        if retain_for_handoff && request.is_some() && screen.stack.is_empty() {
            super::screen_ui::handoff_screen_ui(commands, screen);
        } else {
            super::screen_ui::close_screen_ui(commands, screen);
        }
        if let Some(request) = request {
            let response = match choice {
                Some(index) => ScriptResponse::Choice(crate::state::StoredValue::Int(index)),
                None => ScriptResponse::UiResult(value),
            };
            responses.write(ScriptResponseMessage {
                request,
                response,
            });
            break;
        }
        if !complete || screen.active_root.is_none() {
            break;
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn tick(
    time: Res<Time>,
    story_time: super::playback::StoryTime,
    settings: Option<Res<crate::UserSettings>>,
    mut commands: Commands,
    mut screen: ResMut<ScreenUiState>,
    overlays: Res<OverlayUiState>,
    hierarchy: Query<(&ChildOf, &Children)>,
    mut fades: Query<(
        Entity,
        &mut ScreenFade,
        Option<&FadeResult>,
        Option<&ClosingOverlay>,
        Option<&ContentTransition>,
    )>,
    mut responses: MessageWriter<ScriptResponseMessage>,
    mut redraw: crate::redraw::Redraw,
    readiness: super::screen_ui::OverlayReadiness,
) {
    let snap_entering = story_time.settles_paused_stage();
    for (root, mut fade, result, overlay, content) in &mut fades {
        if settings.as_deref().is_some_and(|s| !s.screen_effects) { fade.duration = std::time::Duration::ZERO; }
        if let Some(content) = content {
            match readiness.images_aggregate_readiness(&content.images) {
                super::screen_ui::AssetReadiness::Pending => {
                    redraw.request();
                    continue;
                }
                super::screen_ui::AssetReadiness::Failed(error) => {
                    crate::script::emit_script_diagnostic(
                        "UI content transition asset failed",
                        &error,
                    );
                    let duration = fade.duration;
                    fade.advance(duration, false);
                }
                super::screen_ui::AssetReadiness::Ready => {
                    let delta = if snap_entering { fade.duration } else { time.delta() };
                    fade.advance(delta, false);
                }
            }
            redraw.request();
            if fade.entered() {
                for &previous in &content.previous {
                    commands.entity(previous).try_despawn();
                }
                if let Ok((parent, children)) = hierarchy.get(root) {
                    let parent = parent.parent();
                    let children: Vec<_> = children.iter().collect();
                    commands.queue(move |world: &mut World| {
                        let live: Vec<_> = children
                            .into_iter()
                            .filter(|&child| world.get_entity(child).is_ok())
                            .collect();
                        if !live.is_empty()
                            && let Ok(mut parent_entity) = world.get_entity_mut(parent)
                        {
                            parent_entity.add_children(&live);
                        }
                    });
                    commands.entity(root).try_despawn();
                } else {
                    commands.entity(root).try_remove::<ContentTransition>();
                }
            }
            continue;
        }
        if overlay.is_some() {
            redraw.request();
            if fade.advance(time.delta(), true) {
                commands.entity(root).try_despawn();
            }
            continue;
        }
        let is_overlay = overlays.roots.values().any(|entity| *entity == root);
        if is_overlay {
            if matches!(
                readiness.root_readiness(root),
                super::screen_ui::AssetReadiness::Pending
            ) {
                redraw.request();
                continue;
            }
        } else if screen.active_root != Some(root) || screen.is_transitioning() {
            continue;
        }
        if fade.entered() && result.is_none() {
            continue;
        }
        redraw.request();
        let delta = if snap_entering && result.is_none() {
            fade.duration
        } else {
            time.delta()
        };
        if fade.advance(delta, result.is_some()) {
            let result = result.expect("closing fade result");
            finish(
                &mut commands,
                &mut screen,
                &mut responses,
                result.value.clone(),
                result.complete,
                result.choice,
                false,
            );
        }
    }
}

#[derive(Clone, Default)]
struct ColorState {
    base: Option<Color>,
    applied: Option<Color>,
}
impl ColorState {
    fn apply(&mut self, color: &mut Color, brightness: f32, alpha: f32) {
        // ImageNode stores an sRGB Color, whereas UiMaterial stores LinearRgba.
        // A representation change is not a new authored style: otherwise an
        // initially hidden material permanently adopts alpha zero as its base.
        if self.applied.map(|value| value.to_linear()) != Some(color.to_linear()) {
            self.base = Some(*color);
        }
        let mut value = self.base.unwrap_or(*color).to_srgba();
        value.red = (value.red * brightness).min(1.0);
        value.green = (value.green * brightness).min(1.0);
        value.blue = (value.blue * brightness).min(1.0);
        value.alpha *= alpha;
        let result = Color::Srgba(value);
        if *color != result {
            *color = result;
        }
        self.applied = Some(result);
    }
}

#[derive(Component, Clone, Default)]
pub(crate) struct AppliedVisual {
    background: ColorState,
    image: ColorState,
    text: ColorState,
    shadow: ColorState,
}

pub(crate) fn apply(
    mut commands: Commands,
    focus: Option<Res<super::focus::Selection>>,
    mut materials: Option<ResMut<Assets<crate::render::ui_quad::UiQuadMaterial>>>,
    parents: Query<&ChildOf>,
    modifiers: Query<(
        Option<&ScreenFade>,
        Option<&HoverBrightness>,
        Option<&PickingInteraction>,
        Option<&super::ui_keyframes::Opacity>,
    )>,
    roots: Query<(), With<ScreenUiRoot>>,
    screen: Res<ScreenUiState>,
    overlays: Res<OverlayUiState>,
    mut colors: Query<
        (
            Entity,
            Option<&mut BackgroundColor>,
            Option<&mut ImageNode>,
            Option<&mut TextColor>,
            Option<&mut TextShadow>,
            Option<&mut AppliedVisual>,
            Option<
                &bevy::ui_render::ui_material::MaterialNode<crate::render::ui_quad::UiQuadMaterial>,
            >,
        ),
        Or<(
            With<BackgroundColor>,
            With<ImageNode>,
            With<TextColor>,
            With<TextShadow>,
            With<
                bevy::ui_render::ui_material::MaterialNode<crate::render::ui_quad::UiQuadMaterial>,
            >,
        )>,
    >,
) {
    for (entity, background, image, text, shadow, cache, material) in &mut colors {
        let (mut alpha, mut brightness) = (1.0, 1.0);
        let mut current = entity;
        let mut interactive = true;
        loop {
            if roots.contains(current) {
                interactive = screen.accepts_input(current, &overlays);
            }
            if let Ok((fade, hover, interaction, opacity)) = modifiers.get(current) {
                if let Some(opacity) = opacity {
                    alpha *= opacity.0;
                }
                if let Some(fade) = fade {
                    alpha *= fade.alpha;
                }
                if let Some(hover) = hover {
                    if matches!(
                        super::focus::interaction(focus.as_deref(), current, interaction.copied().unwrap_or_default()),
                        PickingInteraction::Hovered | PickingInteraction::Pressed
                    ) {
                        brightness *= hover.0;
                    }
                }
            }
            let Ok(parent) = parents.get(current) else {
                break;
            };
            current = parent.parent();
        }
        if !interactive {
            brightness = 1.0;
        }
        if alpha == 1.0 && brightness == 1.0 && cache.is_none() {
            continue;
        }
        let mut next = cache.as_deref().cloned().unwrap_or_default();
        if let Some(mut material) = material.and_then(|handle| {
            materials
                .as_mut()
                .and_then(|assets| assets.get_mut(&handle.0))
        }) {
            let mut color = Color::LinearRgba(material.color);
            next.image.apply(&mut color, brightness, alpha);
            material.color = color.to_linear();
        }
        if let Some(mut color) = background {
            next.background.apply(&mut color.0, brightness, alpha);
        }
        if let Some(mut image) = image {
            next.image.apply(&mut image.color, brightness, alpha);
        }
        if let Some(mut color) = text {
            next.text.apply(&mut color.0, brightness, alpha);
        }
        if let Some(mut shadow) = shadow {
            next.shadow.apply(&mut shadow.color, brightness, alpha);
        }
        if let Some(mut cache) = cache {
            *cache = next;
        } else {
            commands.entity(entity).try_insert(next);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    #[test]
    fn one_nanosecond_closing_fade_has_no_epsilon_floor() {
        let mut fade = ScreenFade::closing(Duration::from_nanos(1));
        assert!(!fade.advance(Duration::ZERO, true));
        assert!(fade.advance(Duration::from_nanos(1), true));
    }
    #[test]
    fn render_alpha_rounding_does_not_finish_an_entrance_early() {
        let mut fade = ScreenFade::new(Duration::from_secs(1));
        assert!(!fade.advance(Duration::from_nanos(999_999_999), false));
        assert_eq!(fade.alpha, 1.0);
        assert!(!fade.entered());
        fade.advance(Duration::from_nanos(1), false);
        assert!(fade.entered());
    }

    #[test]
    fn content_crossfade_waits_for_images_keeps_old_content_and_flattens_after_completion() {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<Assets<Image>>()
            .init_resource::<ScreenUiState>()
            .init_resource::<OverlayUiState>()
            .add_message::<ScriptResponseMessage>()
            .add_message::<bevy::window::RequestRedraw>()
            .add_systems(Update, tick);
        let image = app.world().resource::<Assets<Image>>().reserve_handle();
        let old = app.world_mut().spawn_empty().id();
        let next = app.world_mut().spawn_empty().id();
        let wrapper = app
            .world_mut()
            .spawn((
                ScreenFade::new(Duration::from_millis(200)),
                ContentTransition {
                    previous: vec![old],
                    images: vec![image.clone()],
                },
            ))
            .add_child(next)
            .id();
        let root = app
            .world_mut()
            .spawn_empty()
            .add_children(&[old, wrapper])
            .id();
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_millis(100));
        app.update();
        assert_eq!(
            app.world().get::<ScreenFade>(wrapper).expect("fade").alpha,
            0.0
        );
        assert!(
            !app.world()
                .resource::<Messages<bevy::window::RequestRedraw>>()
                .is_empty()
        );
        app.world_mut()
            .resource_mut::<Assets<Image>>()
            .insert(image.id(), Image::default())
            .expect("reserved image");
        app.update();
        assert_eq!(
            app.world().get::<ScreenFade>(wrapper).expect("fade").alpha,
            0.5
        );
        assert!(app.world().get_entity(old).is_ok());
        app.update();
        assert!(app.world().get_entity(old).is_err());
        assert!(app.world().get_entity(wrapper).is_err());
        assert_eq!(
            app.world()
                .get::<ChildOf>(next)
                .expect("retained content")
                .parent(),
            root
        );
        assert_eq!(
            app.world()
                .get::<Children>(root)
                .expect("flat content")
                .len(),
            1
        );
    }

    #[test]
    fn failed_content_transition_image_exits_and_flattens_instead_of_spinning_redraw() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .init_resource::<ScreenUiState>()
            .init_resource::<OverlayUiState>()
            .add_message::<ScriptResponseMessage>()
            .add_message::<bevy::window::RequestRedraw>()
            .add_systems(Update, tick);

        let missing: Handle<Image> = app
            .world()
            .resource::<AssetServer>()
            .load("nonexistent_content_transition_target.png");
        let old = app.world_mut().spawn_empty().id();
        let next = app.world_mut().spawn_empty().id();
        let wrapper = app
            .world_mut()
            .spawn((
                ScreenFade::new(Duration::from_millis(500)),
                ContentTransition {
                    previous: vec![old],
                    images: vec![missing.clone()],
                },
            ))
            .add_child(next)
            .id();
        let root = app
            .world_mut()
            .spawn_empty()
            .add_children(&[old, wrapper])
            .id();

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while app.world().get_entity(wrapper).is_ok() {
            assert!(
                std::time::Instant::now() < deadline,
                "failed ContentTransition asset must exit cleanly instead of hanging forever"
            );
            std::thread::sleep(Duration::from_millis(5));
            app.update();
        }

        // Retired content and wrapper are despawned; new subtree is flattened under root.
        assert!(app.world().get_entity(old).is_err());
        assert!(app.world().get_entity(wrapper).is_err());
        assert_eq!(
            app.world()
                .get::<ChildOf>(next)
                .expect("flattened next content")
                .parent(),
            root
        );
        assert_eq!(
            app.world()
                .get::<Children>(root)
                .expect("root children")
                .len(),
            1
        );

        // Once settled, subsequent frames emit zero redraw requests (no infinite spin).
        let mut cursor =
            bevy::ecs::message::MessageCursor::<bevy::window::RequestRedraw>::default();
        let _ = cursor
            .read(app.world().resource::<Messages<bevy::window::RequestRedraw>>())
            .count();
        app.update();
        assert_eq!(
            cursor
                .read(app.world().resource::<Messages<bevy::window::RequestRedraw>>())
                .count(),
            0,
            "completed failed ContentTransition must stop requesting redraws"
        );
    }

    #[test]
    fn ecs_material_hidden_prelude_does_not_poison_later_opacity() {
        use crate::render::ui_quad::UiQuadMaterial;
        use bevy::ui_render::ui_material::MaterialNode;
        let mut app = App::new();
        app.init_resource::<Assets<UiQuadMaterial>>()
            .init_resource::<ScreenUiState>()
            .init_resource::<OverlayUiState>()
            .add_systems(Update, apply);
        let material = app
            .world_mut()
            .resource_mut::<Assets<UiQuadMaterial>>()
            .add(UiQuadMaterial {
                image_uv_rect: Vec4::new(0., 0., 1., 1.),
                image_pixel_rect: None,
                sampling: UVec4::ZERO,
                color: LinearRgba::WHITE,
                uv_u: Vec4::X,
                uv_v: Vec4::Y,
                image: Handle::default(),
                parameters: Vec4::ZERO,
                clock: Vec4::ZERO,
                texture1: Handle::default(),
                texture2: Handle::default(),
                texture3: Handle::default(),
                pointer: crate::render::ui_quad::DEFAULT_UI_POINTER,
                custom_uniform: None,
                shader: None,
                blend: crate::ui::UiShaderBlend::Alpha,
                alpha_blend: crate::ui::UiShaderAlphaBlend::Inherit,
            });
        let entity = app
            .world_mut()
            .spawn((
                MaterialNode(material.clone()),
                crate::scene::ui_keyframes::Opacity(0.0),
            ))
            .id();
        for opacity in [0.0, 0.0, 0.25, 1.0, 1.0, 0.0, 1.0] {
            app.world_mut()
                .entity_mut(entity)
                .get_mut::<crate::scene::ui_keyframes::Opacity>()
                .expect("opacity track")
                .0 = opacity;
            app.update();
            let assets = app.world().resource::<Assets<UiQuadMaterial>>();
            assert_eq!(
                assets.get(&material).expect("material").color.alpha,
                opacity
            );
        }
    }

    #[test]
    fn modulation_does_not_accumulate_and_respects_new_styles() {
        let mut state = ColorState::default();
        let mut color = Color::srgba(1.0, 0.5, 0.25, 0.8);
        let original = color;
        for _ in 0..100 {
            state.apply(&mut color, 0.75, 0.5);
        }
        assert_eq!(color.to_srgba().alpha, 0.4);
        state.apply(&mut color, 1.0, 1.0);
        assert_eq!(color, original);
        color = Color::BLACK;
        state.apply(&mut color, 0.75, 0.5);
        state.apply(&mut color, 1.0, 1.0);
        assert_eq!(color.to_srgba(), Color::BLACK.to_srgba());
    }
}
