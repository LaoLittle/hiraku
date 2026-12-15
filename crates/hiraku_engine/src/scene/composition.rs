//! Whole-stage transitions own a renderer snapshot, never per-layer start values.
use std::time::Duration;

use bevy::{asset::LoadState, prelude::*};
use serde::{Deserialize, Serialize};

use super::{ScriptRequestId, ScriptResponse, ScriptResponseMessage, ScriptRuntimeState};
use crate::{effect::stage_composition::{CompositionGpu, CompositionGpuStatus}, script::animation::Easing};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum CompositionCommand {
    Capture,
    Reveal { mask: Option<String>, softness: f32, duration: Duration, easing: Easing },
}

impl CompositionCommand {
    pub(crate) fn resolve_mask(&mut self, textures: Option<&crate::texture::TextureCatalog>) -> Result<(), String> {
        if let Self::Reveal { mask: Some(name), .. } = self {
            crate::texture::resolve_dissolve_mask(textures, name)?;
        }
        Ok(())
    }
}

/// Session-local: replacing the VM drops its requests and held image together.
#[derive(Default)]
pub(crate) enum CompositionState {
    #[default]
    Idle,
    Capture { request: ScriptRequestId, recapture: bool, submitted: bool },
    Held(ScriptRequestId),
    Reveal {
        request: ScriptRequestId, mask: Option<Handle<Image>>, softness: f32,
        duration: Duration, easing: Easing, elapsed: Duration, submitted: bool,
    },
}

impl CompositionState {
    pub(crate) fn active(&self) -> bool { !matches!(self, Self::Idle) }

    /// A capture can interrupt a reveal, but it must freeze the last presented
    /// mixture, not the live destination. Retire the interrupted VM request now;
    /// the new capture receives its own acknowledgement from the renderer.
    pub(super) fn start(&mut self, command: CompositionCommand, request: ScriptRequestId, server: &AssetServer) -> Result<Option<ScriptRequestId>, &'static str> {
        let mut superseded = None;
        *self = match command {
            CompositionCommand::Capture => {
                match self {
                    Self::Idle => (),
                    Self::Reveal { request: previous, .. } => superseded = Some(*previous),
                    Self::Capture { .. } | Self::Held(_) => return Err("a composition capture is already active"),
                }
                Self::Capture { request, recapture: superseded.is_some(), submitted: false }
            }
            CompositionCommand::Reveal { mask, softness, duration, easing } => {
                if !matches!(self, Self::Held(_)) { return Err("revealComposition requires an awaited composition capture"); }
                let mask = mask.map(|path| server.load_builder().with_settings(|settings: &mut bevy::image::ImageLoaderSettings| {
                    settings.is_srgb = false;
                    settings.asset_usage = bevy::asset::RenderAssetUsages::RENDER_WORLD;
                }).load(path));
                Self::Reveal { request, mask, softness, duration, easing, elapsed: Duration::ZERO, submitted: false }
            }
        };
        Ok(superseded)
    }

    fn request(&self) -> Option<ScriptRequestId> {
        match self {
            Self::Capture { request, .. } | Self::Reveal { request, .. } => Some(*request),
            Self::Idle | Self::Held(_) => None,
        }
    }

    pub(super) fn cancel(&mut self, request: ScriptRequestId) {
        if self.request() == Some(request) || matches!(self, Self::Held(owner) if *owner == request) {
            *self = Self::Idle;
        }
    }

    fn tick(&mut self, gpu: &mut ResMut<CompositionGpu>, assets: &AssetServer, delta: Duration, finish: bool) -> Result<Option<ScriptRequestId>, String> {
        use CompositionGpuStatus as Status;
        match self {
            Self::Idle => Ok(None),
            Self::Capture { request, recapture, submitted } => {
                if !*submitted {
                    if *recapture {
                        match gpu.status() {
                            Status::Failed(error) => return Err(error.into()),
                            Status::Idle => return Err("renderer lost the interrupted reveal".into()),
                            _ => gpu.recapture(),
                        }
                    } else {
                        gpu.capture();
                    }
                    *submitted = true;
                } else {
                    match gpu.status() {
                        Status::Captured => {
                            let request = *request;
                            *self = Self::Held(request);
                            return Ok(Some(request));
                        }
                        Status::Pending => (),
                        Status::Failed(message) => return Err(message.into()),
                        _ => return Err("renderer lost the pending stage capture".into()),
                    }
                }
                Ok(None)
            }
            Self::Held(_) => match gpu.status() {
                Status::Captured => Ok(None),
                Status::Failed(message) => Err(message.into()),
                _ => Err("renderer lost the frozen stage".into()),
            },
            Self::Reveal { request, mask, softness, duration, easing, elapsed, submitted } => {
                if !*submitted {
                    match gpu.status() {
                        Status::Captured => (),
                        Status::Failed(message) => return Err(message.into()),
                        _ => return Err("renderer lost the frozen stage before reveal".into()),
                    }
                    if let Some(image) = mask {
                        match assets.load_state(image.id()) {
                            LoadState::Failed(error) => return Err(format!("could not load composition mask: {error}")),
                            LoadState::Loaded => (),
                            _ => return Ok(None),
                        }
                    }
                    gpu.reveal(mask.take(), *softness);
                    if finish { gpu.set_progress(1.0); }
                    *submitted = true;
                    return Ok(None);
                }
                match gpu.status() {
                    Status::Pending if finish => gpu.set_progress(1.0),
                    Status::Pending => (), // the first blend has not rendered; do not spend scene time
                    Status::RevealReady => {
                        let next = if finish { *duration } else { elapsed.saturating_add(delta).min(*duration) };
                        if !duration.is_zero() && next == *elapsed { return Ok(None); }
                        *elapsed = next;
                        gpu.set_progress(reveal_progress(*elapsed, *duration, *easing));
                    }
                    Status::Complete => {
                        let request = *request;
                        gpu.clear();
                        *self = Self::Idle;
                        return Ok(Some(request));
                    }
                    Status::Failed(message) => return Err(message.into()),
                    _ => return Err("renderer lost the pending stage reveal".into()),
                }
                Ok(None)
            }
        }
    }
}

fn reveal_progress(elapsed: Duration, duration: Duration, easing: Easing) -> f32 {
    if elapsed >= duration { return 1.0; }
    // Exactly one means the final GPU frame. Overshoot curves and f32 rounding
    // must not release an operation before its authored native duration.
    easing.sample((elapsed.as_secs_f64() / duration.as_secs_f64()) as f32).clamp(0.0, 1.0_f32.next_down())
}

pub(crate) fn update(
    mut runtime: ResMut<ScriptRuntimeState>,
    mut pending: ResMut<super::command_runtime::PendingScriptCommands>,
    mut gpu: Option<ResMut<CompositionGpu>>,
    cameras: Query<&Camera, With<crate::render::camera::WorldCamera3d>>,
    assets: Res<AssetServer>, time: super::playback::StoryTime,
    exit: Option<Res<crate::runtime_control::ExitDrain>>,
    mut responses: MessageWriter<ScriptResponseMessage>, mut redraw: crate::redraw::Redraw,
) {
    if runtime.composition.active() && (exit.is_some_and(|exit| exit.is_pending())
        || runtime.is_failed() || runtime.composition.request().is_some_and(|id| !runtime.owns_request(id))
        || (matches!(runtime.composition, CompositionState::Held(_)) && !runtime.story().is_some_and(|story| story.has_executions()))) {
        runtime.composition = CompositionState::Idle;
    }
    if !runtime.composition.active() {
        if let Some(gpu) = gpu.as_mut() && !matches!(gpu.status(), CompositionGpuStatus::Idle) {
            gpu.clear();
            redraw.request();
        }
        return;
    }
    if !matches!(runtime.composition, CompositionState::Held(_)) { redraw.request(); }
    // Request the endpoint; only the renderer can acknowledge it.
    let finish = runtime.composition.request().is_some_and(|request| runtime.story()
        .is_some_and(|story| story.click_finish_requested(request)));
    let result = match gpu.as_mut() {
        None => Err("stage composition renderer is unavailable".into()),
        Some(_) if !cameras.single().is_ok_and(|camera| camera.is_active) => Err("stage composition requires an active primary stage camera".into()),
        Some(gpu) => runtime.composition.tick(gpu, &assets, time.transition_delta(), finish),
    };
    match result {
        Ok(Some(request)) => { responses.write(ScriptResponseMessage { request, response: ScriptResponse::Continue }); }
        Ok(None) => (),
        Err(error) => {
            if let Some(gpu) = gpu.as_deref_mut() { gpu.clear(); }
            runtime.composition = CompositionState::Idle;
            super::command_runtime::fail_runtime(&mut runtime, &mut pending, "stage composition failed", &error);
            redraw.request();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::{capabilities::StoryEffect, story::{compile_story_bytecode, StoryRuntime, StoryRuntimeEvent}};

    #[test]
    fn authoring_waits_for_both_composition_requests_and_preserves_native_time() {
        let code = compile_story_bytecode("stage.hks", r#"
            scene.captureComposition().await()
            log("frozen")
            scene.revealComposition().dissolve("screen", 0.25).easing(.easeOut).time(0.000000001s).await()
            log("revealed")
            scene.captureComposition().await()
            log("recaptured")
            scene.revealComposition().time(500ms).await()
            log("mixed")
        "#).unwrap();
        let mut story = StoryRuntime::new(code).unwrap();
        for (expected, next) in [
            (CompositionCommand::Capture, "frozen"),
            (CompositionCommand::Reveal { mask: Some("screen".into()), softness: 0.25,
                easing: Easing::EaseOut, duration: Duration::from_nanos(1) }, "revealed"),
            (CompositionCommand::Capture, "recaptured"),
            (CompositionCommand::Reveal { mask: None, softness: 0.0,
                easing: Easing::Linear, duration: Duration::from_millis(500) }, "mixed"),
        ] {
            let Some(StoryRuntimeEvent::TaskEffect { effect: StoryEffect::Composition(effect), instance, .. }) = story.step().unwrap()
                else { panic!("expected composition operation") };
            assert_eq!(effect, expected);
            assert!(story.step().unwrap().is_none());
            assert!(story.snapshot().is_err(), "a renderer-owned operation is not a checkpoint");
            story.complete_task_effect(instance).unwrap();
            assert_eq!(story.step().unwrap(), Some(StoryRuntimeEvent::Effect(StoryEffect::Log(next.into()))));
        }
    }

    #[test]
    fn recapture_retires_the_reveal_but_waits_for_its_own_renderer_request() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()));
        let assets = app.world().resource::<AssetServer>();
        let code = compile_story_bytecode("interrupt.hks", r#"
            let old = scene.revealComposition().time(60s)
            scene.captureComposition().await()
            old.await()
            log("recaptured")
        "#).unwrap();
        for already_submitted in [false, true] {
            let mut runtime = ScriptRuntimeState::default();
            runtime.start_story(StoryRuntime::new(code.clone()).unwrap());
            runtime.composition = CompositionState::Held(ScriptRequestId(1));
            let old = ScriptRequestId(2);
            let next = ScriptRequestId(3);
            assert!(runtime.composition.start(CompositionCommand::Capture, next, assets).is_err());
            for request in [old, next] {
                let story = runtime.story_mut().unwrap();
                let Some(StoryRuntimeEvent::TaskEffect { instance, effect: StoryEffect::Composition(command), .. }) = story.step().unwrap()
                    else { panic!("expected composition submission") };
                story.bind_effect_request(request, instance).unwrap();
                let replaced = runtime.composition.start(command, request, assets).unwrap();
                if request == old {
                    assert_eq!(replaced, None);
                    let CompositionState::Reveal { submitted, elapsed, .. } = &mut runtime.composition else { panic!("expected reveal") };
                    if already_submitted {
                        *submitted = true;
                        *elapsed = Duration::from_millis(30);
                    }
                } else {
                    assert_eq!(replaced, Some(old));
                    runtime.supersede_effect_request(replaced.unwrap()).unwrap();
                }
            }
            assert!(!runtime.owns_request(old));
            assert!(runtime.owns_request(next));
            assert!(matches!(runtime.composition, CompositionState::Capture { request, recapture: true, submitted: false } if request == next));
            assert!(runtime.composition.start(CompositionCommand::Capture, ScriptRequestId(4), assets).is_err());
            let Some(StoryRuntimeEvent::CancelEffect { request: Some(cancelled), .. }) = runtime.story_mut().unwrap().step().unwrap()
                else { panic!("superseded operation must lose its request") };
            assert_eq!(cancelled, old);
            runtime.composition.cancel(cancelled);
            assert_eq!(runtime.composition.request(), Some(next));
            assert!(runtime.story_mut().unwrap().step().unwrap().is_none());
            runtime.consume_response(next, &ScriptResponse::Continue).unwrap();
            assert_eq!(runtime.story_mut().unwrap().step().unwrap(),
                Some(StoryRuntimeEvent::Effect(StoryEffect::Log("recaptured".into()))));
        }
    }

    #[test]
    fn recapture_does_not_overwrite_a_failed_render_receipt() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()));
        let mut gpu = CompositionGpu::default();
        gpu.reveal(None, 0.0); // no GPU capture: renderer publishes a terminal failure
        app.insert_resource(gpu).add_systems(Update, |mut gpu: ResMut<CompositionGpu>, server: Res<AssetServer>| {
            let CompositionGpuStatus::Failed(message) = gpu.status() else { panic!("expected failed reveal receipt") };
            let mut state = CompositionState::Capture { request: ScriptRequestId(9), recapture: true, submitted: false };
            assert_eq!(state.tick(&mut gpu, &server, Duration::from_secs(60), true), Err(message.into()));
            assert_eq!(gpu.status(), CompositionGpuStatus::Failed(message));
        });
        app.update();
    }

    #[test]
    fn frozen_pixels_are_never_written_into_a_logical_scene_checkpoint() {
        let mut runtime = ScriptRuntimeState::default();
        let owner = ScriptRequestId(8);
        runtime.composition = CompositionState::Held(owner);
        runtime.composition.cancel(ScriptRequestId(7));
        let scene = crate::state::SceneSharedState::default();
        assert!(crate::script::story::capture_runtime_save(&runtime, &scene)
            .unwrap_err().to_string().contains("finish the composition reveal"));
        runtime.composition.cancel(owner);
        assert!(!runtime.composition.active());
    }

    #[test]
    fn missing_renderer_fails_the_wait_and_releases_the_transient() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_resource::<super::super::command_runtime::PendingScriptCommands>()
            .add_message::<ScriptResponseMessage>()
            .add_systems(Update, update);
        let code = compile_story_bytecode("stage.hks", "scene.captureComposition().await()").unwrap();
        let mut story = StoryRuntime::new(code).unwrap();
        let Some(StoryRuntimeEvent::TaskEffect { instance, .. }) = story.step().unwrap() else { panic!("capture") };
        let request = ScriptRequestId(5);
        story.bind_effect_request(request, instance).unwrap();
        let mut runtime = ScriptRuntimeState::default();
        runtime.start_story(story);
        let assets = app.world().resource::<AssetServer>();
        let reveal = CompositionCommand::Reveal { mask: None, softness: 0.0, duration: Duration::ZERO, easing: Easing::Linear };
        assert!(runtime.composition.start(reveal, request, assets).is_err());
        assert_eq!(runtime.composition.start(CompositionCommand::Capture, request, assets).unwrap(), None);
        runtime.composition.cancel(ScriptRequestId(4));
        assert!(runtime.composition.active());
        app.insert_resource(runtime);
        app.update();
        let runtime = app.world().resource::<ScriptRuntimeState>();
        assert!(runtime.failure().is_some_and(|error| error.contains("renderer is unavailable")));
        assert!(!runtime.composition.active());
        assert!(app.world().resource::<Messages<ScriptResponseMessage>>().is_empty());
    }
}
