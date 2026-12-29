use crate::scene::command_runtime::{OverlayUiState, SceneSharedState, ScreenUiState, ScriptRuntimeState, UiFonts, UiStyle};
#[cfg(test)]
use crate::scene::command_runtime::{BTreeMap, PendingScriptCommands, ScriptResponseMessage};
use bevy::prelude::*;
use crate::{script::story::UiCommand, scene::{screen_ui::{spawn_screen_ui_with_cache, screen_images_ready}, SCREEN_MODAL_ACTIVE_Z, SCREEN_MODAL_PENDING_Z, SCREEN_MODAL_STRIDE, SCREEN_OVERLAY_ORDER_MAX, SCREEN_OVERLAY_ORDER_MIN, SCREEN_READY_FRAMES, SCREEN_ACTIVE_Z}};

pub(super) fn cancel_ui_overlay(
    world: &mut World,
    request: crate::script::story::ScriptRequestId,
    effect: &crate::script::capabilities::StoryEffect,
) -> bool {
    use crate::script::capabilities::StoryEffect;
    use crate::scene::screen_ui::{OverlayOperationOwner, OverlayOperationWait};
    if matches!(effect, StoryEffect::HidePrinter { .. }) {
        crate::scene::screen_ui::printer_visibility::cancel(world, request);
        return true;
    }
    let name = match effect {
        StoryEffect::MountUiOverlay { name, .. } | StoryEffect::UnmountUiOverlay { name, .. } => name,
        _ => return false,
    };
    let mut owned = world.query::<(Entity, &OverlayOperationOwner)>();
    let mut roots: Vec<_> = owned.iter(world).filter_map(|(entity, owner)| (owner.0 == request).then_some(entity)).collect();
    let mut pending = world.query::<(Entity, &OverlayOperationWait)>();
    let waits: Vec<_> = pending.iter(world).filter_map(|(entity, wait)| {
        if wait.done != request { return None; }
        // A later wait may have taken root ownership, but this request still
        // addresses precisely its original root, never an instance-key lookup.
        if let Some(root) = wait.root && !roots.contains(&root) { roots.push(root); }
        Some(entity)
    }).collect();
    let mut removed_current = false;
    if let Some(mut overlays) = world.get_resource_mut::<OverlayUiState>() {
        if overlays.roots.get(name).is_some_and(|root| roots.contains(root)) {
            overlays.roots.remove(name);
            removed_current = true;
        }
        overlays.retiring.retain(|key, root| {
            let remove = key == name && roots.contains(root);
            removed_current |= remove;
            !remove
        });
    }
    for entity in roots.into_iter().chain(waits) {
        if let Ok(entity) = world.get_entity_mut(entity) {
            entity.despawn();
        }
    }
    if removed_current {
        if let Some(mut runtime) = world.get_resource_mut::<ScriptRuntimeState>() {
            runtime.mounted_ui_overlays.remove(name);
        }
    }
    true
}

fn overlay_wait(
    commands: &mut Commands,
    root: Option<Entity>,
    done: Option<crate::script::story::ScriptRequestId>,
    until_removed: bool,
) {
    if let Some(done) = done {
        if let Some(root) = root {
            commands.entity(root).try_insert(crate::scene::screen_ui::OverlayOperationOwner(done));
        }
        commands.spawn(crate::scene::screen_ui::OverlayOperationWait { root, done, until_removed });
    }
}

fn hide_overlay(
    commands: &mut Commands,
    overlay_state: &mut OverlayUiState,
    name: String,
    duration: std::time::Duration,
    done: Option<crate::script::story::ScriptRequestId>,
) {
    let starting = overlay_state.roots.remove(&name);
    let root = starting.or_else(|| overlay_state.retiring.get(&name).copied());
    overlay_wait(commands, root, done, true);
    let Some(root) = starting else { return; };
    overlay_state.retiring.insert(name.clone(), root);
    // Explicit teardown replaces the lifetime, rather than allowing its timer
    // to cut a longer authored fade short.
    commands.entity(root).try_remove::<crate::scene::screen_ui::OverlayLifetime>();
    if !duration.is_zero() {
        commands.queue(move |world: &mut World| {
            if let Ok(mut entity) = world.get_entity_mut(root) {
                if let Some(mut fade) = entity.get_mut::<crate::scene::ui_visuals::ScreenFade>() {
                    fade.dismiss(duration);
                } else {
                    entity.insert(crate::scene::ui_visuals::ScreenFade::closing(duration));
                }
                entity.insert(crate::scene::ui_visuals::ClosingOverlay);
            }
        });
    } else {
        commands.entity(root).try_despawn();
    }
}


pub(super) fn retained_overlay(overlays: &OverlayUiState, name: &str) -> Option<Entity> {
    if !name.starts_with("__mounted.") { return None; }
    overlays.roots.get(name).or_else(|| overlays.retiring.get(name)).copied()
}

#[allow(clippy::too_many_arguments)]
pub(in crate::scene) fn dispatch_ui_command(
    command: UiCommand,
    commands: &mut Commands,
    asset_server: &AssetServer,
    images: &Assets<Image>,
    uploaded_images: Option<&crate::scene::screen_ui::deferred_image::UploadedImages>,
    ui_fonts: &UiFonts,
    ui_style: &UiStyle,
    screen_state: &mut ScreenUiState,
    overlay_state: &mut OverlayUiState,
    canvas: &crate::HirakuCanvas,
    preview: &mut crate::scene::save_preview::SavePreview,
    preview_cache: Option<&mut crate::scene::save_preview::SavePreviewCache>,
    scene: &mut SceneSharedState,
) {
    match command {
        UiCommand::SetPrinterVisible { visible, duration, clear, done } => {
            if scene.0.printer_visible != visible {
                scene.0.printer_visible = visible;
            }
            commands.queue(move |world: &mut World| {
                crate::scene::screen_ui::printer_visibility::set_visible(world, visible, duration, clear, done);
            });
        }
        UiCommand::ShowScreen { screen, done, push } => {
            if !screen_state.has_modal() && screen_state.stack.is_empty() {
                crate::scene::save_preview::capture(commands, canvas, preview);
            }
            let spawned = spawn_screen_ui_with_cache(
                commands,
                asset_server,
                preview_cache,
                ui_fonts,
                ui_style,
                &screen,
                true,
            );
            let root = spawned.root;
            let mut previous = screen_state.active_root.take().or_else(|| {
                (!push).then(|| screen_state.handoff_root.take()).flatten()
            });
            if let Some(stale_handoff) = screen_state.handoff_root.take() {
                commands.entity(stale_handoff).try_despawn();
            }
            if push {
                if let Some(root) = previous.take() {
                    screen_state.stack.push((root, screen_state.waiting.take()));
                }
                for (index, (root, _)) in screen_state.stack.iter().enumerate() {
                    commands
                        .entity(*root)
                        .try_insert(GlobalZIndex(SCREEN_MODAL_ACTIVE_Z + index as i32 * SCREEN_MODAL_STRIDE));
                }
            }
            let depth_offset = screen_state.stack.len() as i32 * SCREEN_MODAL_STRIDE;
            let images_ready = screen_images_ready(images, uploaded_images, &spawned.image_handles);
            if previous.is_none() && images_ready && preview.capture.is_none() {
                commands.entity(root).insert((
                    Visibility::Inherited,
                    GlobalZIndex(SCREEN_MODAL_ACTIVE_Z + depth_offset),
                ));
                screen_state.active_root = Some(root);
                screen_state.waiting = done;
            } else {
                commands.entity(root).insert((
                    Visibility::Hidden,
                    GlobalZIndex(SCREEN_MODAL_PENDING_Z + depth_offset),
                ));
                screen_state.pending_root = Some(crate::ui::PendingScreenRoot {
                    entity: root,
                    previous,
                    wait_images: spawned.image_handles,
                    ready_frames_remaining: SCREEN_READY_FRAMES,
                    done,
                });
                screen_state.waiting = None;
            }
        }
        UiCommand::ShowOverlay {
            name,
            screen,
            lifetime,
            done,
        } => {
            if let Some(root) = retained_overlay(overlay_state, &name) {
                overlay_wait(commands, Some(root), done, lifetime.is_some());
                return;
            }
            let printer = name == crate::scene::screen_ui::printer_visibility::DIALOGUE_OVERLAY;
            if printer {
                overlay_state.roots.remove(&name);
                commands.queue(crate::scene::screen_ui::printer_visibility::retire);
            } else if let Some(root) = overlay_state.roots.remove(&name) {
                commands.entity(root).try_despawn();
            }
            let spawned = spawn_screen_ui_with_cache(
                commands,
                asset_server,
                preview_cache,
                ui_fonts,
                ui_style,
                &screen,
                false,
            );
            let order = screen.effective_overlay_order(printer);
            let clamped = order.clamp(SCREEN_OVERLAY_ORDER_MIN, SCREEN_OVERLAY_ORDER_MAX);
            commands.entity(spawned.root).insert((
                Visibility::Inherited,
                GlobalZIndex(SCREEN_ACTIVE_Z.saturating_add(clamped)),
                crate::scene::screen_ui::OverlayOrder(order),
                crate::render::ui_quad::UiImageAssets(spawned.image_handles),
            ));
            if printer {
                commands.entity(spawned.root)
                    .insert(crate::scene::screen_ui::printer_visibility::PrinterUiRoot::default());
            }
            if let Some(duration) = lifetime {
                commands
                    .entity(spawned.root)
                    .insert(crate::scene::screen_ui::OverlayLifetime(
                        Timer::new(duration, TimerMode::Once),
                    ));
            }
            overlay_wait(commands, Some(spawned.root), done, lifetime.is_some());
            overlay_state.roots.insert(name, spawned.root);
        }
        UiCommand::AwaitOverlay { name, done } => {
            overlay_wait(commands, overlay_state.roots.get(&name).copied(), Some(done), false);
        }
        UiCommand::HideOverlay { name, duration, done } => {
            hide_overlay(commands, overlay_state, name, duration, done);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use crate::script::{story::ScriptRequestId, capabilities::StoryEffect};
    use crate::scene::screen_ui::{OverlayOperationOwner, OverlayOperationWait};
    use crate::{ui::ScreenUiRoot, state::DialogueSnapshot};

    #[test]
    fn script_ui_opens_preserve_the_selected_playback_mode() {
        let screen = crate::script::ui::evaluate_ui_component_named_with_args(
            "memory://notice.hks", "box { text(\"notice\") }",
            Default::default(), &Default::default(), &Default::default(),
            &[crate::state::StoredValue::Map(BTreeMap::new())],
        ).unwrap();
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_resource::<ScreenUiState>().init_resource::<OverlayUiState>();
        let world = app.world_mut();
        let assets = world.resource::<AssetServer>().clone();
        let mut scene = SceneSharedState::default();
        scene.0.input_mode.fast_forward = true;
        let mut run = |world: &mut World, command| {
            let visible = match &command {
                UiCommand::SetPrinterVisible { visible, .. } => Some(*visible),
                _ => None,
            };
            let mut screens = world.remove_resource::<ScreenUiState>().unwrap();
            let mut overlays = world.remove_resource::<OverlayUiState>().unwrap();
            let mut queue = bevy::ecs::world::CommandQueue::default();
            dispatch_ui_command(command, &mut Commands::new(&mut queue, world), &assets, &Assets::default(), None,
                &UiFonts { regular: Handle::default(), _fonts: vec![] }, &UiStyle::default(),
                &mut screens, &mut overlays, &crate::HirakuCanvas { image: Handle::default(), size: UVec2::ONE },
                &mut Default::default(), None, &mut scene);
            world.insert_resource(screens);
            world.insert_resource(overlays);
            queue.apply(world);
            assert!(scene.0.input_mode.fast_forward);
            if let Some(visible) = visible {
                assert_eq!(scene.0.printer_visible, visible);
            }
        };
        let overlay = |name: &str| UiCommand::ShowOverlay {
            name: name.into(), screen: screen.clone(), lifetime: None, done: None,
        };
        run(world, overlay("__mounted.1"));
        let mounted = world.resource::<OverlayUiState>().roots["__mounted.1"];
        run(world, overlay("__mounted.1"));
        assert_eq!(world.resource::<OverlayUiState>().roots["__mounted.1"], mounted);

        let printer = crate::scene::screen_ui::printer_visibility::DIALOGUE_OVERLAY;
        run(world, overlay(printer));
        let root = world.resource::<OverlayUiState>().roots[printer];
        let present = |visible| UiCommand::SetPrinterVisible { visible, duration: Duration::ZERO, clear: false, done: None };
        run(world, present(false));
        run(world, present(true));
        run(world, present(true));
        assert_eq!(world.resource::<OverlayUiState>().roots[printer], root);

        let parent = world.spawn_empty().id();
        world.resource_mut::<ScreenUiState>().active_root = Some(parent);
        run(world, UiCommand::ShowScreen { screen, done: None, push: true });
        let screens = world.resource::<ScreenUiState>();
        assert_eq!(screens.stack.last().map(|(entity, _)| *entity), Some(parent));
        assert!(screens.active_root.is_some_and(|root| root != parent));
    }

    #[test]
    fn cancelling_overlay_request_never_removes_its_replacement() {
        let mut world = World::new();
        world.init_resource::<OverlayUiState>();
        let old_request = ScriptRequestId(1);
        let new_request = ScriptRequestId(2);
        let old = world.spawn(OverlayOperationOwner(new_request)).id();
        let replacement = world.spawn(OverlayOperationOwner(new_request)).id();
        world.resource_mut::<OverlayUiState>().roots.insert("__mounted.2".into(), replacement);
        world.resource_mut::<OverlayUiState>().retiring.insert("__mounted.1".into(), old);
        let old_wait = world.spawn(OverlayOperationWait { root: Some(old), done: old_request, until_removed: true }).id();
        let new_wait = world.spawn(OverlayOperationWait { root: Some(replacement), done: new_request, until_removed: true }).id();
        let effect = StoryEffect::MountUiOverlay {
            name: "__mounted.1".into(), component: std::sync::Arc::new("ui/notice.hks".into()),
            arguments: vec![hiraku_script::Value::Map(hiraku_script::IndexMap::new())],
            lifetime: Some(Duration::from_secs(1)),
        };
        assert!(cancel_ui_overlay(&mut world, old_request, &effect));
        assert!(world.get_entity(old).is_err());
        assert!(world.get_entity(old_wait).is_err());
        assert!(world.get_entity(replacement).is_ok());
        assert!(world.get_entity(new_wait).is_ok());
        assert_eq!(world.resource::<OverlayUiState>().roots["__mounted.2"], replacement);
        assert!(!world.resource::<OverlayUiState>().retiring.contains_key("__mounted.1"));
    }

    #[test]
    fn repeated_teardown_waits_for_the_same_root_and_cannot_shorten_its_fade() {
        use crate::scene::screen_ui::{OverlayLifetime, expire_overlays};
        use crate::scene::ui_visuals::{ClosingOverlay, tick};
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<Assets<Image>>()
            .init_resource::<ScreenUiState>()
            .init_resource::<OverlayUiState>()
            .add_message::<ScriptResponseMessage>()
            .add_message::<bevy::window::RequestRedraw>()
            .add_systems(Update, (tick, expire_overlays).chain());
        let root = app.world_mut().spawn((
            ScreenUiRoot,
            OverlayLifetime(Timer::new(Duration::from_nanos(1), TimerMode::Once)),
        )).id();
        let mut overlays = OverlayUiState::default();
        overlays.roots.insert("__mounted.1".into(), root);
        hide_overlay(&mut app.world_mut().commands(), &mut overlays, "__mounted.1".into(),
            Duration::from_nanos(2), Some(ScriptRequestId(10)));
        hide_overlay(&mut app.world_mut().commands(), &mut overlays, "__mounted.1".into(),
            Duration::ZERO, Some(ScriptRequestId(11)));
        app.world_mut().insert_resource(overlays);
        app.world_mut().flush();
        assert!(app.world().get::<OverlayLifetime>(root).is_none());
        assert!(app.world().get::<ClosingOverlay>(root).is_some());
        app.world_mut().resource_mut::<Time>().advance_by(Duration::from_nanos(1));
        app.update();
        assert!(app.world().get_entity(root).is_ok());
        assert!(app.world().resource::<Messages<ScriptResponseMessage>>().is_empty());
        app.update();
        assert!(app.world().get_entity(root).is_err());
        app.world_mut().resource_mut::<Time>().advance_by(Duration::ZERO);
        app.update();
        let responses: Vec<_> = app.world_mut().resource_mut::<Messages<ScriptResponseMessage>>()
            .drain().map(|response| response.request).collect();
        assert_eq!(responses, vec![ScriptRequestId(10), ScriptRequestId(11)]);
        assert!(app.world().resource::<OverlayUiState>().retiring.is_empty());
    }

    #[test]
    fn printer_hide_retains_its_state_and_show_cancels_only_the_old_fade() {
        use crate::scene::screen_ui::printer_visibility as printer;
        use crate::script::{story::{StoryRuntime, StoryRuntimeEvent}};
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<ScreenUiState>()
            .init_resource::<OverlayUiState>()
            .init_resource::<SceneSharedState>()
            .init_resource::<ScriptRuntimeState>()
            .init_resource::<PendingScriptCommands>()
            .add_message::<ScriptResponseMessage>()
            .add_systems(Update, printer::tick);
        let root = app.world_mut().spawn((
            ScreenUiRoot, Visibility::Inherited, printer::PrinterUiRoot::default(),
            crate::scene::widgets::UiLocalState(BTreeMap::from([
                ("counter".into(), hiraku_script::Value::Int(7)),
            ])),
        )).id();
        let text = app.world_mut().spawn((Text::new("buffered text"), ChildOf(root))).id();
        app.world_mut().resource_mut::<OverlayUiState>().roots
            .insert(printer::DIALOGUE_OVERLAY.into(), root);
        app.world_mut().resource_mut::<SceneSharedState>().0.dialogue = Some(DialogueSnapshot {
            speaker: "Alice".into(), text: "buffered text".into(),
            ..Default::default()
        });
        let code = crate::script::story::compile_story_bytecode("printer_lifecycle.hks", r#"
            printer.hide().time(500ms).await()
            printer.hide().time(1s).await()
            log("joined interrupted hide")
        "#).unwrap();
        let mut story = StoryRuntime::new(code).unwrap();
        let first = match story.step().unwrap() {
            Some(StoryRuntimeEvent::TaskEffect { instance, effect: StoryEffect::HidePrinter { .. }, .. }) => instance,
            event => panic!("first hide: {event:?}"),
        };
        story.bind_effect_request(ScriptRequestId(60), first).unwrap();
        assert!(story.step().unwrap().is_none());
        app.world_mut().resource_mut::<ScriptRuntimeState>().start_story(story);
        printer::set_visible(app.world_mut(), false, Duration::from_millis(500), false, Some(ScriptRequestId(60)));
        app.world_mut().resource_mut::<Time>().advance_by(Duration::from_millis(16));
        app.update();
        assert_eq!(*app.world().get::<Visibility>(root).unwrap(), Visibility::Inherited);
        assert!(app.world().resource::<Messages<ScriptResponseMessage>>().is_empty());
        assert!(!app.world().resource::<ScreenUiState>().accepts_input(
            root, app.world().resource::<OverlayUiState>()));
        // Entering maximum-speed skip mid-fade must release this story wait on
        // the next frame, without spending another 484 ms at UI speed.
        app.world_mut().init_resource::<crate::scene::playback::FastForward>();
        app.world_mut().resource_mut::<crate::scene::playback::FastForward>().active = true;
        app.update();
        assert_eq!(*app.world().get::<Visibility>(root).unwrap(), Visibility::Hidden);
        let responses: Vec<_> = app.world_mut().resource_mut::<Messages<ScriptResponseMessage>>().drain().collect();
        assert_eq!(responses.len(), 1);
        assert_eq!(responses[0].request, ScriptRequestId(60));
        app.world_mut().resource_mut::<crate::scene::playback::FastForward>().active = false;
        let second = {
            let mut runtime = app.world_mut().resource_mut::<ScriptRuntimeState>();
            let story = runtime.story_mut().unwrap();
            story.consume_response(responses[0].request, &responses[0].response).unwrap();
            let instance = match story.step().unwrap() {
                Some(StoryRuntimeEvent::TaskEffect { instance, effect: StoryEffect::HidePrinter { .. }, .. }) => instance,
                event => panic!("second hide: {event:?}"),
            };
            story.bind_effect_request(ScriptRequestId(61), instance).unwrap();
            assert!(story.step().unwrap().is_none());
            instance
        };
        printer::set_visible(app.world_mut(), true, Duration::ZERO, false, None);
        assert_eq!(app.world().resource::<OverlayUiState>().roots[printer::DIALOGUE_OVERLAY], root);
        assert_eq!(*app.world().get::<Visibility>(root).unwrap(), Visibility::Inherited);
        assert_eq!(app.world().get::<crate::scene::widgets::UiLocalState>(root).unwrap().0["counter"], hiraku_script::Value::Int(7));
        assert_eq!(app.world().get::<Text>(text).unwrap().0, "buffered text");
        assert_eq!(app.world().resource::<SceneSharedState>().0.dialogue.as_ref().unwrap().text, "buffered text");
        printer::set_visible(app.world_mut(), false, Duration::from_secs(1), true, Some(ScriptRequestId(61)));
        app.world_mut().resource_mut::<Time>().advance_by(Duration::from_millis(100));
        app.update();
        printer::set_visible(app.world_mut(), true, Duration::ZERO, false, None);
        // The VM records actual operation cancellation, not a fabricated completion.
        {
            let mut runtime = app.world_mut().resource_mut::<ScriptRuntimeState>();
            let story = runtime.story_mut().unwrap();
            assert!(matches!(story.step().unwrap(), Some(StoryRuntimeEvent::CancelEffect {
                instance, request: Some(ScriptRequestId(61)), effect: StoryEffect::HidePrinter { .. },
            }) if instance == second));
            assert!(matches!(story.step().unwrap(), Some(StoryRuntimeEvent::Effect(StoryEffect::Log(text)))
                if text == "joined interrupted hide"));
        }
        assert!(cancel_ui_overlay(app.world_mut(), ScriptRequestId(61),
            &StoryEffect::HidePrinter { duration: Some(Duration::from_secs(1)), clear: true }));
        app.world_mut().resource_mut::<Time>().advance_by(Duration::from_secs(2));
        app.update();
        assert_eq!(*app.world().get::<Visibility>(root).unwrap(), Visibility::Inherited);
        assert_eq!(app.world().resource::<OverlayUiState>().roots[printer::DIALOGUE_OVERLAY], root);
        assert!(app.world().resource::<Messages<ScriptResponseMessage>>().is_empty());
        assert_eq!(app.world().get::<Text>(text).unwrap().0, "buffered text");
    }

    #[test]
    fn mounted_overlay_layers_above_dialogue_even_when_mounted_first() {
        let mut world = World::new();
        let asset_server = {
            let mut app = App::new();
            app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()));
            app.world().resource::<AssetServer>().clone()
        };
        world.insert_resource(asset_server);
        world.insert_resource(Assets::<Image>::default());
        world.insert_resource(crate::scene::UiFonts {
            regular: Handle::default(),
            _fonts: Vec::new(),
        });
        world.insert_resource(crate::scene::UiStyle {
            line_size: 28.0,
            line_color: Color::WHITE,
            choice_button_bg: Color::BLACK,
            choice_button_hovered: Color::BLACK,
            choice_button_pressed: Color::BLACK,
            choice_button_border: Color::WHITE,
            choice_text_color: Color::WHITE,
        });

        let eval = |src: &str| {
            crate::script::ui::evaluate_ui_component_named_with_args(
                "memory://overlay.hks",
                src,
                crate::script::ui::UiContext::default(),
                &crate::texture::TextureCatalog::default(),
                &crate::glossary::TermCatalog::default(),
                &[crate::state::StoredValue::Map(BTreeMap::new())],
            )
            .expect("valid ui screen")
        };

        let quickmenu = eval("box { text(\"quickmenu\") }");
        let dialogue = eval("box { text(\"dialogue\") }");
        let explicit_under = eval("box { text(\"under\") }.overlayOrder(-2)");

        assert_eq!(quickmenu.effective_overlay_order(false), crate::ui::DEFAULT_MOUNTED_OVERLAY_ORDER);
        assert_eq!(dialogue.effective_overlay_order(true), crate::ui::DEFAULT_DIALOGUE_OVERLAY_ORDER);
        assert_eq!(explicit_under.effective_overlay_order(false), -2);

        let mut overlay_state = OverlayUiState::default();
        let mut screen_state = ScreenUiState::default();
        let mut preview = crate::scene::save_preview::SavePreview::default();
        let mut scene = SceneSharedState::default();
        let canvas = crate::HirakuCanvas {
            image: Handle::default(),
            size: UVec2::new(1920, 1080),
        };

        // Mount quickmenu FIRST, then mount DIALOGUE_OVERLAY AFTER it.
        {
            let asset_server = world.resource::<AssetServer>().clone();
            let ui_fonts = world.resource::<crate::scene::UiFonts>().clone();
            let ui_style = world.resource::<crate::scene::UiStyle>().clone();
            let images = Assets::<Image>::default();
            let mut commands = world.commands();
            dispatch_ui_command(
                UiCommand::ShowOverlay {
                    name: "ui.quickmenu::main".into(),
                    screen: quickmenu,
                    lifetime: None,
                    done: None,
                },
                &mut commands,
                &asset_server,
                &images,
                None,
                &ui_fonts,
                &ui_style,
                &mut screen_state,
                &mut overlay_state,
                &canvas,
                &mut preview,
                None,
                &mut scene,
            );
            dispatch_ui_command(
                UiCommand::ShowOverlay {
                    name: crate::scene::screen_ui::printer_visibility::DIALOGUE_OVERLAY.into(),
                    screen: dialogue,
                    lifetime: None,
                    done: None,
                },
                &mut commands,
                &asset_server,
                &images,
                None,
                &ui_fonts,
                &ui_style,
                &mut screen_state,
                &mut overlay_state,
                &canvas,
                &mut preview,
                None,
                &mut scene,
            );
            dispatch_ui_command(
                UiCommand::ShowOverlay {
                    name: "ui.under::main".into(),
                    screen: explicit_under,
                    lifetime: None,
                    done: None,
                },
                &mut commands,
                &asset_server,
                &images,
                None,
                &ui_fonts,
                &ui_style,
                &mut screen_state,
                &mut overlay_state,
                &canvas,
                &mut preview,
                None,
                &mut scene,
            );
        }
        world.flush();

        let qm_root = overlay_state.roots["ui.quickmenu::main"];
        let dlg_root = overlay_state.roots[crate::scene::screen_ui::printer_visibility::DIALOGUE_OVERLAY];
        let under_root = overlay_state.roots["ui.under::main"];
        let qm_z = world.get::<GlobalZIndex>(qm_root).unwrap().0;
        let dlg_z = world.get::<GlobalZIndex>(dlg_root).unwrap().0;
        let under_z = world.get::<GlobalZIndex>(under_root).unwrap().0;

        assert!(
            qm_z > dlg_z,
            "mounted overlay ({qm_z}) must render above dialogue ({dlg_z})"
        );
        assert!(
            qm_z < SCREEN_MODAL_ACTIVE_Z,
            "mounted overlay ({qm_z}) must remain below modal screens ({SCREEN_MODAL_ACTIVE_Z})"
        );
        assert!(
            under_z < dlg_z,
            "explicit negative overlayOrder ({under_z}) must stay below dialogue ({dlg_z})"
        );
    }
}
