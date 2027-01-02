//! Whole-stage transitions own a renderer snapshot, never per-layer start values.
use std::time::Duration;

use bevy::{
    asset::{AssetId, LoadState, RenderAssetUsages},
    ecs::system::SystemParam,
    prelude::*,
};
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
    HeldBypassed(Option<ScriptRequestId>),
    Reveal {
        request: ScriptRequestId, mask: Option<Handle<Image>>, softness: f32,
        duration: Duration, easing: Easing, elapsed: Duration, submitted: bool,
        bypassed: bool,
    },
}

pub(crate) fn skip_bypass_active(
    fast_forward: Option<&super::playback::FastForward>,
    history: Option<&super::DialogueHistoryState>,
    host_seek: Option<&crate::runtime_control::HostSeekTarget>,
) -> bool {
    fast_forward.is_some_and(|ff| ff.active)
        || history.is_some_and(|h| h.seek.forward.is_some())
        || host_seek.is_some_and(|s| s.current.is_some())
}

impl CompositionState {
    pub(crate) fn active(&self) -> bool { !matches!(self, Self::Idle) }

    /// Returns `true` whenever a GPU `FrozenStage` capture, hold, or active reveal
    /// owns or expects a fixed-dimension stage render target.
    pub(crate) fn uses_gpu_freeze(&self) -> bool {
        matches!(
            self,
            Self::Capture { .. }
                | Self::Held(_)
                | Self::Reveal { bypassed: false, .. }
        )
    }

    pub(crate) fn is_held(&self) -> bool {
        matches!(self, Self::Held(_) | Self::HeldBypassed(_))
    }

    /// Single-owner fast-path transition for `skip_bypass` ingress.
    /// Returns `Ok(true)` if the command completed immediately with 0 GPU frames,
    /// `Ok(false)` if an active GPU state (`Held` / `Reveal`) must fall through
    /// to normal dispatch + `tick(..., skip_bypass = true)` so GPU clears cleanly,
    /// or `Err` if the state transition is invalid.
    pub(super) fn try_bypass_immediate(&mut self, command: &CompositionCommand) -> Result<bool, &'static str> {
        match (command, &*self) {
            (CompositionCommand::Capture, Self::Idle) => {
                *self = Self::HeldBypassed(None);
                Ok(true)
            }
            (CompositionCommand::Reveal { .. }, Self::HeldBypassed(_)) => {
                *self = Self::Idle;
                Ok(true)
            }
            (CompositionCommand::Capture, Self::Reveal { .. })
            | (CompositionCommand::Reveal { .. }, Self::Held(_)) => Ok(false),
            (CompositionCommand::Capture, Self::Capture { .. } | Self::Held(_) | Self::HeldBypassed(_)) => {
                Err("a composition capture is already active")
            }
            (CompositionCommand::Reveal { .. }, Self::Idle | Self::Capture { .. } | Self::Reveal { .. }) => {
                Err("revealComposition requires an awaited composition capture")
            }
        }
    }

    /// A capture can interrupt a reveal, but it must freeze the last presented
    /// mixture, not the live destination. Retire the interrupted VM request now;
    /// the new capture receives its own acknowledgement from the renderer.
    pub(super) fn start(&mut self, command: CompositionCommand, request: ScriptRequestId, server: &AssetServer) -> Result<Option<ScriptRequestId>, &'static str> {
        let mut superseded = None;
        *self = match command {
            CompositionCommand::Capture => {
                let mut recapture = false;
                match self {
                    Self::Idle => (),
                    Self::Reveal { request: previous, bypassed, .. } => {
                        superseded = Some(*previous);
                        recapture = !*bypassed;
                    }
                    Self::Capture { .. } | Self::Held(_) | Self::HeldBypassed(_) => {
                        return Err("a composition capture is already active");
                    }
                }
                Self::Capture { request, recapture, submitted: false }
            }
            CompositionCommand::Reveal { mask, softness, duration, easing } => {
                let bypassed = match self {
                    Self::Held(_) => false,
                    Self::HeldBypassed(_) => true,
                    _ => return Err("revealComposition requires an awaited composition capture"),
                };
                let mask = if bypassed {
                    None
                } else {
                    mask.map(|path| server.load_builder().with_settings(|settings: &mut bevy::image::ImageLoaderSettings| {
                        settings.is_srgb = false;
                        settings.asset_usage = bevy::asset::RenderAssetUsages::RENDER_WORLD;
                    }).load(path))
                };
                Self::Reveal {
                    request,
                    mask,
                    softness,
                    duration,
                    easing,
                    elapsed: Duration::ZERO,
                    submitted: false,
                    bypassed,
                }
            }
        };
        Ok(superseded)
    }

    fn request(&self) -> Option<ScriptRequestId> {
        match self {
            Self::Capture { request, .. } | Self::Reveal { request, .. } => Some(*request),
            Self::Idle | Self::Held(_) | Self::HeldBypassed(_) => None,
        }
    }

    pub(super) fn cancel(&mut self, request: ScriptRequestId) {
        if self.request() == Some(request)
            || matches!(self, Self::Held(owner) if *owner == request)
            || matches!(self, Self::HeldBypassed(Some(owner)) if *owner == request)
        {
            *self = Self::Idle;
        }
    }

    fn tick(
        &mut self,
        mut gpu: Option<&mut CompositionGpu>,
        assets: &AssetServer,
        delta: Duration,
        finish: bool,
        destination_ready: bool,
        skip_bypass: bool,
    ) -> Result<Option<ScriptRequestId>, String> {
        use CompositionGpuStatus as Status;
        match self {
            Self::Idle | Self::HeldBypassed(_) => Ok(None),
            Self::Capture { request, recapture, submitted } => {
                if skip_bypass {
                    let request = *request;
                    if let Some(gpu) = gpu.as_deref_mut() {
                        gpu.clear();
                    }
                    *self = Self::HeldBypassed(Some(request));
                    return Ok(Some(request));
                }
                let Some(gpu) = gpu else {
                    return Err("stage composition renderer is unavailable".into());
                };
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
            Self::Held(owner) => {
                if skip_bypass {
                    let owner = *owner;
                    if let Some(gpu) = gpu.as_deref_mut() {
                        gpu.clear();
                    }
                    *self = Self::HeldBypassed(Some(owner));
                    return Ok(None);
                }
                let Some(gpu) = gpu else {
                    return Err("stage composition renderer is unavailable".into());
                };
                match gpu.status() {
                    Status::Captured => Ok(None),
                    Status::Failed(message) => Err(message.into()),
                    _ => Err("renderer lost the frozen stage".into()),
                }
            }
            Self::Reveal { request, mask, softness, duration, easing, elapsed, submitted, bypassed } => {
                if skip_bypass || *bypassed {
                    let request = *request;
                    if let Some(gpu) = gpu.as_deref_mut() {
                        gpu.clear();
                    }
                    *self = Self::Idle;
                    return Ok(Some(request));
                }
                let Some(gpu) = gpu else {
                    return Err("stage composition renderer is unavailable".into());
                };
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
                    if !destination_ready {
                        return Ok(None);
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

fn image_ready(
    id: AssetId<Image>,
    assets: &AssetServer,
    images: Option<&Assets<Image>>,
    uploads: Option<&super::screen_ui::deferred_image::UploadedImages>,
) -> bool {
    if matches!(assets.load_state(id), LoadState::Failed(_)) || id == AssetId::default() {
        return true;
    }
    let Some(images) = images else {
        return true;
    };
    let Some(image) = images.get(id) else {
        return false;
    };
    if image.asset_usage.contains(RenderAssetUsages::RENDER_WORLD)
        && let Some(uploads) = uploads
    {
        return uploads.is_uploaded(id);
    }
    true
}

#[derive(SystemParam)]
pub(crate) struct DestinationReadiness<'w, 's> {
    shared: Option<Res<'w, super::SceneSharedState>>,
    stage: Option<Res<'w, super::StageState>>,
    pending_characters: Option<Res<'w, super::PendingCharacterShows>>,
    images: Option<Res<'w, Assets<Image>>>,
    uploads: Option<Res<'w, super::screen_ui::deferred_image::UploadedImages>>,
    video_player: Option<Res<'w, hiraku_video::VideoPlayer>>,
    pictures: Query<
        'w,
        's,
        (
            &'static super::pictures::PictureEntity,
            &'static super::WorldSprite,
            Option<&'static Mesh3d>,
            Option<&'static MeshMaterial3d<super::WorldSpriteMaterial>>,
        ),
        Without<super::pictures::PreviousPicture>,
    >,
    videos: Query<'w, 's, &'static super::video_pictures::VideoPicture>,
    backgrounds: Query<
        'w,
        's,
        (
            &'static super::WorldSprite,
            Option<&'static Mesh3d>,
            Option<&'static MeshMaterial3d<super::WorldSpriteMaterial>>,
        ),
        (
            With<super::BackgroundLayer>,
            Without<super::pictures::PictureEntity>,
        ),
    >,
}

impl DestinationReadiness<'_, '_> {
    pub(crate) fn is_ready(&self, assets: &AssetServer) -> bool {
        let images = self.images.as_deref();
        let uploads = self.uploads.as_deref();
        if self
            .pending_characters
            .as_deref()
            .is_some_and(|pending| !pending.items.is_empty())
        {
            return false;
        }
        if self
            .stage
            .as_deref()
            .is_some_and(|stage| !stage.pending_character_restore.is_empty())
        {
            return false;
        }
        if let Some(bg_entity) = self.stage.as_deref().and_then(|stage| stage.background) {
            let Ok((sprite, mesh, material)) = self.backgrounds.get(bg_entity) else {
                return false;
            };
            let image_failed = sprite
                .image
                .as_ref()
                .is_some_and(|handle| matches!(assets.load_state(handle.id()), LoadState::Failed(_)));
            if let Some(image) = sprite.image.as_ref()
                && !image_ready(image.id(), assets, images, uploads)
            {
                return false;
            }
            if !image_failed && (mesh.is_none() || material.is_none()) {
                return false;
            }
        }
        let Some(shared) = self.shared.as_deref() else {
            return true;
        };
        for (id, picture) in &shared.0.pictures {
            if picture.fade.as_ref().is_some_and(|fade| fade.remove) {
                continue;
            }
            if picture.video.is_some() {
                let Some(player) = self.video_player.as_deref() else {
                    continue;
                };
                let status = self
                    .videos
                    .iter()
                    .find_map(|video| video.status(id, picture, player));
                let ready = matches!(
                    status,
                    Some((_, true))
                        | Some((
                            hiraku_video::VideoPlaybackState::Failed(_)
                                | hiraku_video::VideoPlaybackState::Finished
                                | hiraku_video::VideoPlaybackState::Skipped,
                            _
                        ))
                );
                if !ready {
                    return false;
                }
                continue;
            }
            let Some((_, sprite, mesh, material)) =
                self.pictures.iter().find(|(marker, _, _, _)| marker.0 == *id)
            else {
                return false;
            };
            let image_failed = sprite
                .image
                .as_ref()
                .is_some_and(|handle| matches!(assets.load_state(handle.id()), LoadState::Failed(_)));
            if let Some(image) = sprite.image.as_ref() {
                if image
                    .path()
                    .is_some_and(|path| path.to_string() != picture.path)
                {
                    return false;
                }
                if !image_ready(image.id(), assets, images, uploads) {
                    return false;
                }
            }
            if !image_failed && (mesh.is_none() || material.is_none()) {
                return false;
            }
            if let Some(dissolve) = &picture.dissolve {
                let Some(mask) = sprite
                    .dissolve
                    .as_ref()
                    .filter(|mask| mask.path == dissolve.path)
                else {
                    return false;
                };
                if !image_ready(mask.image.id(), assets, images, uploads) {
                    return false;
                }
            }
            if let Some(clip_path) = shared.0.clips.picture_mask(id) {
                let Some(mask) = sprite
                    .clip_mask
                    .as_ref()
                    .filter(|mask| mask.path().is_none_or(|path| path.to_string() == clip_path))
                else {
                    return false;
                };
                if !image_ready(mask.id(), assets, images, uploads) {
                    return false;
                }
            }
        }
        true
    }
}

fn reveal_progress(elapsed: Duration, duration: Duration, easing: Easing) -> f32 {
    if elapsed >= duration { return 1.0; }
    // Exactly one means the final GPU frame. Overshoot curves and f32 rounding
    // must not release an operation before its authored native duration.
    easing.sample((elapsed.as_secs_f64() / duration.as_secs_f64()) as f32).clamp(0.0, 1.0_f32.next_down())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn update(
    mut runtime: ResMut<ScriptRuntimeState>,
    mut pending: ResMut<super::command_runtime::PendingScriptCommands>,
    mut gpu: Option<ResMut<CompositionGpu>>,
    cameras: Query<&Camera, With<crate::render::camera::WorldCamera3d>>,
    assets: Res<AssetServer>,
    time: super::playback::StoryTime,
    readiness: DestinationReadiness,
    exit: Option<Res<crate::runtime_control::ExitDrain>>,
    (fast_forward, history, host_seek): (
        Option<Res<super::playback::FastForward>>,
        Option<Res<super::DialogueHistoryState>>,
        Option<Res<crate::runtime_control::HostSeekTarget>>,
    ),
    mut responses: MessageWriter<ScriptResponseMessage>,
    mut redraw: crate::redraw::Redraw,
) {
    if runtime.composition.active() && (exit.is_some_and(|exit| exit.is_pending())
        || runtime.is_failed() || runtime.composition.request().is_some_and(|id| !runtime.owns_request(id))
        || (runtime.composition.is_held() && !runtime.story().is_some_and(|story| story.has_executions()))) {
        runtime.composition = CompositionState::Idle;
    }
    if !runtime.composition.active() {
        if let Some(gpu) = gpu.as_mut() && !matches!(gpu.status(), CompositionGpuStatus::Idle) {
            gpu.clear();
            redraw.request();
        }
        return;
    }
    let skip_bypass = skip_bypass_active(
        fast_forward.as_deref(),
        history.as_deref(),
        host_seek.as_deref(),
    );
    let immediate_bypass = skip_bypass
        || matches!(
            runtime.composition,
            CompositionState::HeldBypassed(_) | CompositionState::Reveal { bypassed: true, .. }
        );
    if !runtime.composition.is_held()
        || (skip_bypass && matches!(runtime.composition, CompositionState::Held(_)))
    {
        redraw.request();
    }
    let destination_ready = if immediate_bypass {
        true
    } else {
        let ready = readiness.is_ready(&assets);
        if let Some(gpu) = gpu.as_mut() {
            gpu.set_destination_ready(ready);
        }
        ready
    };
    // Request the endpoint; only the renderer can acknowledge it.
    let finish = runtime.composition.request().is_some_and(|request| runtime.story()
        .is_some_and(|story| story.click_finish_requested(request)));
    let result = if immediate_bypass {
        runtime.composition.tick(
            gpu.as_deref_mut(),
            &assets,
            time.transition_delta(),
            finish,
            destination_ready,
            skip_bypass,
        )
    } else {
        match gpu.as_deref_mut() {
            None => Err("stage composition renderer is unavailable".into()),
            Some(_) if !cameras.single().is_ok_and(|camera| camera.is_active) => {
                Err("stage composition requires an active primary stage camera".into())
            }
            Some(gpu) => runtime.composition.tick(
                Some(gpu),
                &assets,
                time.transition_delta(),
                finish,
                destination_ready,
                skip_bypass,
            ),
        }
    };
    match result {
        Ok(Some(request)) => {
            responses.write(ScriptResponseMessage { request, response: ScriptResponse::Continue });
            redraw.request();
        }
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
            assert_eq!(state.tick(Some(&mut gpu), &server, Duration::from_secs(60), true, true, false), Err(message.into()));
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

    #[test]
    fn reveal_holds_frozen_stage_until_replacement_picture_mesh_and_upload_are_ready() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<Mesh>()
            .init_asset::<super::super::WorldSpriteMaterial>()
            .init_resource::<super::super::command_runtime::PendingScriptCommands>()
            .init_resource::<super::super::SceneSharedState>()
            .init_resource::<super::super::PendingCharacterShows>()
            .init_resource::<super::super::StageState>()
            .init_resource::<super::super::screen_ui::deferred_image::UploadedImages>()
            .add_message::<ScriptResponseMessage>()
            .add_message::<bevy::window::RequestRedraw>()
            .add_systems(Update, update);

        // Spawn an active primary WorldCamera3d.
        app.world_mut().spawn((
            Camera::default(),
            crate::render::camera::WorldCamera3d::test_marker(),
        ));

        // Put CompositionGpu in Captured state.
        let mut gpu = CompositionGpu::default();
        gpu.capture();
        gpu.mark_captured_for_test();
        app.insert_resource(gpu);

        // Create a story runtime waiting on revealComposition().
        let code = compile_story_bytecode(
            "stage_ready.hks",
            "scene.revealComposition().time(0ms).await()",
        )
        .unwrap();
        let mut story = StoryRuntime::new(code).unwrap();
        let Some(StoryRuntimeEvent::TaskEffect { instance, .. }) = story.step().unwrap() else {
            panic!("expected reveal task effect");
        };
        let request = ScriptRequestId(11);
        story.bind_effect_request(request, instance).unwrap();
        let mut runtime = ScriptRuntimeState::default();
        runtime.start_story(story);
        runtime.composition = CompositionState::Held(ScriptRequestId(10));
        let assets = app.world().resource::<AssetServer>().clone();
        runtime
            .composition
            .start(
                CompositionCommand::Reveal {
                    mask: None,
                    softness: 0.0,
                    duration: Duration::ZERO,
                    easing: Easing::Linear,
                },
                request,
                &assets,
            )
            .unwrap();
        app.insert_resource(runtime);

        // Insert a replacement picture into SceneSharedState (not spawned yet).
        super::super::pictures::apply_picture_command(
            &mut app
                .world_mut()
                .resource_mut::<super::super::SceneSharedState>()
                .0
                .pictures,
            super::super::pictures::PictureCommand::Show {
                ease: Default::default(),
                view: super::super::pictures::PictureView::Scene,
                dissolve: None,
                post_process: None,
                blend_mode: Default::default(),
                shader: None,
                video: None,
                replace: false,
                screen_space: false,
                size: Some([1920.0, 1080.0]),
                slice: None,
                color: None,
                id: "bg_main".into(),
                path: "textures/room.png".into(),
                rect: None,
                position: [50.0, 50.0],
                scale: [1.0, 1.0],
                rotation: 0.0,
                layer: 1.0,
                seconds: 0.0,
            },
        )
        .unwrap();

        // 1. Entity not spawned yet -> must hold frozen stage (not submit reveal).
        app.update();
        assert_eq!(app.world().resource::<CompositionGpu>().status(), CompositionGpuStatus::Captured);
        assert!(!app.world().resource::<CompositionGpu>().destination_ready());
        assert!(matches!(
            app.world().resource::<ScriptRuntimeState>().composition,
            CompositionState::Reveal { submitted: false, .. }
        ));

        // 2. Entity spawned with reserved (unloaded) image and no Mesh3d -> still held.
        let image_handle = app.world().resource::<Assets<Image>>().reserve_handle();
        let pic_entity = app
            .world_mut()
            .spawn((
                super::super::pictures::PictureEntity("bg_main".into()),
                super::super::WorldSprite::from_image(image_handle.clone()),
            ))
            .id();
        app.update();
        assert_eq!(app.world().resource::<CompositionGpu>().status(), CompositionGpuStatus::Captured);
        assert!(!app.world().resource::<CompositionGpu>().destination_ready());

        // 3. Image decoded into Assets<Image>, but Mesh3d/MeshMaterial3d not attached yet -> still held.
        app.world_mut()
            .resource_mut::<Assets<Image>>()
            .insert(image_handle.id(), Image::default())
            .unwrap();
        app.update();
        assert_eq!(app.world().resource::<CompositionGpu>().status(), CompositionGpuStatus::Captured);
        assert!(!app.world().resource::<CompositionGpu>().destination_ready());

        // 4. Mesh3d + MeshMaterial3d attached, but GpuImage not uploaded yet -> still held.
        let mesh = app.world_mut().resource_mut::<Assets<Mesh>>().add(Rectangle::new(1920.0, 1080.0));
        let mat = app.world_mut().resource_mut::<Assets<super::super::WorldSpriteMaterial>>().reserve_handle();
        app.world_mut()
            .entity_mut(pic_entity)
            .insert((Mesh3d(mesh), MeshMaterial3d(mat)));
        app.update();
        assert_eq!(app.world().resource::<CompositionGpu>().status(), CompositionGpuStatus::Captured);
        assert!(!app.world().resource::<CompositionGpu>().destination_ready());

        // 5. Image uploaded to GPU -> reveal finally submits!
        app.world()
            .resource::<super::super::screen_ui::deferred_image::UploadedImages>()
            .mark_uploaded_for_test(image_handle.id());
        app.update();
        assert!(app.world().resource::<CompositionGpu>().destination_ready());
        assert_eq!(app.world().resource::<CompositionGpu>().status(), CompositionGpuStatus::Pending);
        assert!(matches!(
            app.world().resource::<ScriptRuntimeState>().composition,
            CompositionState::Reveal { submitted: true, .. }
        ));
    }

    #[test]
    fn reveal_holds_frozen_stage_while_pending_characters_are_loading() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_resource::<super::super::command_runtime::PendingScriptCommands>()
            .init_resource::<super::super::SceneSharedState>()
            .init_resource::<super::super::PendingCharacterShows>()
            .init_resource::<super::super::StageState>()
            .add_message::<ScriptResponseMessage>()
            .add_message::<bevy::window::RequestRedraw>()
            .add_systems(Update, update);

        app.world_mut().spawn((
            Camera::default(),
            crate::render::camera::WorldCamera3d::test_marker(),
        ));
        let mut gpu = CompositionGpu::default();
        gpu.capture();
        gpu.mark_captured_for_test();
        app.insert_resource(gpu);

        let code = compile_story_bytecode(
            "char_ready.hks",
            "scene.revealComposition().time(500ms).await()",
        )
        .unwrap();
        let mut story = StoryRuntime::new(code).unwrap();
        let Some(StoryRuntimeEvent::TaskEffect { instance, .. }) = story.step().unwrap() else {
            panic!("expected reveal task effect");
        };
        let request = ScriptRequestId(21);
        story.bind_effect_request(request, instance).unwrap();
        let mut runtime = ScriptRuntimeState::default();
        runtime.start_story(story);
        runtime.composition = CompositionState::Held(ScriptRequestId(20));
        let assets = app.world().resource::<AssetServer>().clone();
        runtime
            .composition
            .start(
                CompositionCommand::Reveal {
                    mask: None,
                    softness: 0.0,
                    duration: Duration::from_millis(500),
                    easing: Easing::Linear,
                },
                request,
                &assets,
            )
            .unwrap();
        app.insert_resource(runtime);

        // Simulate a pending character restore.
        app.world_mut()
            .resource_mut::<super::super::StageState>()
            .pending_character_restore
            .push(crate::state::SpriteSnapshot {
                id: "alice".into(),
                path: "characters/alice.png".into(),
                x: 0.0,
                y: 0.0,
                layer: 2.0,
                scale: 1.0,
                alpha: 1.0,
                rect: None,
                focused: false,
            });
        app.update();
        assert_eq!(app.world().resource::<CompositionGpu>().status(), CompositionGpuStatus::Captured);
        assert!(!app.world().resource::<CompositionGpu>().destination_ready());
        assert!(matches!(
            app.world().resource::<ScriptRuntimeState>().composition,
            CompositionState::Reveal { submitted: false, .. }
        ));

        // Once character restore finishes, reveal submits cleanly.
        app.world_mut()
            .resource_mut::<super::super::StageState>()
            .pending_character_restore
            .clear();
        app.update();
        assert!(app.world().resource::<CompositionGpu>().destination_ready());
        assert_eq!(app.world().resource::<CompositionGpu>().status(), CompositionGpuStatus::Pending);
    }

    #[test]
    fn skip_bypass_completes_capture_and_reveal_without_destination_readiness_or_camera() {
        enum Trigger {
            FastForward,
            HistorySeek,
            HostSeek,
        }

        for trigger in [Trigger::FastForward, Trigger::HistorySeek, Trigger::HostSeek] {
            let mut app = App::new();
            app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
                .init_asset::<Image>()
                .init_resource::<super::super::command_runtime::PendingScriptCommands>()
                .init_resource::<super::super::SceneSharedState>()
                .init_resource::<super::super::PendingCharacterShows>()
                .init_resource::<super::super::StageState>()
                .init_resource::<super::super::screen_ui::deferred_image::UploadedImages>()
                .init_resource::<CompositionGpu>()
                .add_message::<ScriptResponseMessage>()
                .add_message::<bevy::window::RequestRedraw>()
                .add_systems(Update, update);

            // Intentionally no WorldCamera3d and unready destination (pending character restore).
            app.world_mut()
                .resource_mut::<super::super::StageState>()
                .pending_character_restore
                .push(crate::state::SpriteSnapshot {
                    id: "alice".into(),
                    path: "characters/alice.png".into(),
                    x: 0.0,
                    y: 0.0,
                    layer: 2.0,
                    scale: 1.0,
                    alpha: 1.0,
                    rect: None,
                    focused: false,
                });

            match trigger {
                Trigger::FastForward => {
                    app.insert_resource(super::super::playback::FastForward {
                        active: true,
                        ..Default::default()
                    });
                }
                Trigger::HistorySeek => {
                    let mut history = super::super::DialogueHistoryState::default();
                    history.seek.forward = Some(crate::state::SeekKind::Scene);
                    app.insert_resource(history);
                }
                Trigger::HostSeek => {
                    let mut seek = crate::runtime_control::HostSeekTarget::default();
                    seek.current = Some(crate::runtime_control::HostLineSeek::new(
                        "scene.hks".into(),
                        10,
                    ));
                    app.insert_resource(seek);
                }
            }

            let code = compile_story_bytecode(
                "skip_bypass.hks",
                "scene.captureComposition().await()\nscene.revealComposition().time(500ms).await()",
            )
            .unwrap();
            let mut story = StoryRuntime::new(code).unwrap();
            let Some(StoryRuntimeEvent::TaskEffect { instance, .. }) = story.step().unwrap() else {
                panic!("expected capture");
            };
            let capture_req = ScriptRequestId(31);
            story.bind_effect_request(capture_req, instance).unwrap();
            let mut runtime = ScriptRuntimeState::default();
            runtime.start_story(story);
            let assets = app.world().resource::<AssetServer>().clone();
            runtime
                .composition
                .start(CompositionCommand::Capture, capture_req, &assets)
                .unwrap();
            app.insert_resource(runtime);

            // Capture completes immediately -> HeldBypassed(Some(capture_req)), GPU stays Idle.
            app.update();
            assert!(matches!(
                app.world().resource::<ScriptRuntimeState>().composition,
                CompositionState::HeldBypassed(Some(id)) if id == capture_req
            ));
            assert_eq!(app.world().resource::<CompositionGpu>().status(), CompositionGpuStatus::Idle);
            let mut responses = app
                .world_mut()
                .resource_mut::<Messages<ScriptResponseMessage>>();
            assert!(responses.drain().any(|m| m.request == capture_req));

            // Consume capture response and step to reveal.
            let reveal_req = ScriptRequestId(32);
            {
                let mut runtime = app.world_mut().resource_mut::<ScriptRuntimeState>();
                runtime
                    .consume_response(capture_req, &ScriptResponse::Continue)
                    .unwrap();
                let story = runtime.story_mut().unwrap();
                let Some(StoryRuntimeEvent::TaskEffect { instance, effect: StoryEffect::Composition(cmd), .. }) =
                    story.step().unwrap()
                else {
                    panic!("expected reveal");
                };
                story.bind_effect_request(reveal_req, instance).unwrap();
                runtime.composition.start(cmd, reveal_req, &assets).unwrap();
                assert!(matches!(
                    runtime.composition,
                    CompositionState::Reveal { bypassed: true, mask: None, .. }
                ));
            }

            // Reveal completes immediately -> Idle, skipping DestinationReadiness & camera gate.
            app.update();
            assert!(!app.world().resource::<ScriptRuntimeState>().composition.active());
            assert_eq!(app.world().resource::<CompositionGpu>().status(), CompositionGpuStatus::Idle);
            let mut responses = app
                .world_mut()
                .resource_mut::<Messages<ScriptResponseMessage>>();
            assert!(responses.drain().any(|m| m.request == reveal_req));
        }
    }

    #[test]
    fn mid_transition_skip_bypass_clears_gpu_from_held_and_reveal() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_resource::<super::super::command_runtime::PendingScriptCommands>()
            .init_resource::<super::super::StageState>()
            .add_message::<ScriptResponseMessage>()
            .add_message::<bevy::window::RequestRedraw>()
            .add_systems(Update, update);

        // 1. Mid-transition Ctrl press while Held(owner) with active GPU capture.
        let mut gpu = CompositionGpu::default();
        gpu.capture();
        gpu.mark_captured_for_test();
        app.insert_resource(gpu);
        app.insert_resource(super::super::playback::FastForward {
            active: true,
            ..Default::default()
        });

        let code = compile_story_bytecode("mid_held.hks", "scene.revealComposition().time(500ms).await()").unwrap();
        let mut story = StoryRuntime::new(code).unwrap();
        let Some(StoryRuntimeEvent::TaskEffect { instance, .. }) = story.step().unwrap() else {
            panic!("expected reveal");
        };
        let reveal_req = ScriptRequestId(42);
        story.bind_effect_request(reveal_req, instance).unwrap();
        let mut runtime = ScriptRuntimeState::default();
        runtime.start_story(story);
        let held_owner = ScriptRequestId(41);
        runtime.composition = CompositionState::Held(held_owner);
        app.insert_resource(runtime);

        app.update();
        assert_eq!(app.world().resource::<CompositionGpu>().status(), CompositionGpuStatus::Idle);
        assert!(matches!(
            app.world().resource::<ScriptRuntimeState>().composition,
            CompositionState::HeldBypassed(Some(id)) if id == held_owner
        ));
        assert!(app.world().resource::<Messages<ScriptResponseMessage>>().is_empty());

        // 2. Mid-transition Ctrl press while Reveal { submitted: true } is in flight on GPU.
        {
            let mut gpu = app.world_mut().resource_mut::<CompositionGpu>();
            gpu.capture();
            gpu.mark_captured_for_test();
            gpu.reveal(None, 0.0);
            assert_eq!(gpu.status(), CompositionGpuStatus::Pending);
        }
        {
            let mut runtime = app.world_mut().resource_mut::<ScriptRuntimeState>();
            runtime.composition = CompositionState::Reveal {
                request: reveal_req,
                mask: None,
                softness: 0.0,
                duration: Duration::from_millis(500),
                easing: Easing::Linear,
                elapsed: Duration::ZERO,
                submitted: true,
                bypassed: false,
            };
        }
        app.update();
        assert_eq!(app.world().resource::<CompositionGpu>().status(), CompositionGpuStatus::Idle);
        assert!(!app.world().resource::<ScriptRuntimeState>().composition.active());
        let mut responses = app
            .world_mut()
            .resource_mut::<Messages<ScriptResponseMessage>>();
        assert!(responses.drain().any(|m| m.request == reveal_req));
    }

    #[test]
    fn releasing_ctrl_between_bypassed_capture_and_reveal_still_bypasses_reveal() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_resource::<super::super::command_runtime::PendingScriptCommands>()
            .init_resource::<super::super::StageState>()
            .init_resource::<CompositionGpu>()
            .add_message::<ScriptResponseMessage>()
            .add_message::<bevy::window::RequestRedraw>()
            .add_systems(Update, update);

        // FastForward is FALSE (user released Ctrl before Reveal!) and there is no camera / GPU capture.
        app.insert_resource(super::super::playback::FastForward::default());
        app.world_mut()
            .resource_mut::<super::super::StageState>()
            .pending_character_restore
            .push(crate::state::SpriteSnapshot {
                id: "alice".into(),
                path: "characters/alice.png".into(),
                x: 0.0,
                y: 0.0,
                layer: 2.0,
                scale: 1.0,
                alpha: 1.0,
                rect: None,
                focused: false,
            });

        let code = compile_story_bytecode("released.hks", "scene.revealComposition().dissolve(\"missing.png\", 0.2).time(500ms).await()").unwrap();
        let mut story = StoryRuntime::new(code).unwrap();
        let Some(StoryRuntimeEvent::TaskEffect { instance, .. }) = story.step().unwrap() else {
            panic!("expected reveal");
        };
        let reveal_req = ScriptRequestId(51);
        story.bind_effect_request(reveal_req, instance).unwrap();
        let mut runtime = ScriptRuntimeState::default();
        runtime.start_story(story);
        runtime.composition = CompositionState::HeldBypassed(None);
        let assets = app.world().resource::<AssetServer>().clone();
        runtime
            .composition
            .start(
                CompositionCommand::Reveal {
                    mask: Some("missing.png".into()),
                    softness: 0.2,
                    duration: Duration::from_millis(500),
                    easing: Easing::Linear,
                },
                reveal_req,
                &assets,
            )
            .unwrap();
        assert!(matches!(
            runtime.composition,
            CompositionState::Reveal { bypassed: true, mask: None, .. }
        ));
        app.insert_resource(runtime);

        app.update();
        let runtime = app.world().resource::<ScriptRuntimeState>();
        assert!(!runtime.is_failed(), "unexpected failure: {:?}", runtime.failure());
        assert!(!runtime.composition.active());
        assert_eq!(app.world().resource::<CompositionGpu>().status(), CompositionGpuStatus::Idle);
        let mut responses = app
            .world_mut()
            .resource_mut::<Messages<ScriptResponseMessage>>();
        assert!(responses.drain().any(|m| m.request == reveal_req));
    }

    #[test]
    fn interrupting_bypassed_reveal_sets_recapture_false() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()));
        let assets = app.world().resource::<AssetServer>().clone();

        let mut state = CompositionState::HeldBypassed(None);
        let old_req = ScriptRequestId(61);
        let new_req = ScriptRequestId(62);
        assert_eq!(
            state
                .start(
                    CompositionCommand::Reveal {
                        mask: None,
                        softness: 0.0,
                        duration: Duration::from_secs(1),
                        easing: Easing::Linear,
                    },
                    old_req,
                    &assets,
                )
                .unwrap(),
            None
        );
        assert!(matches!(state, CompositionState::Reveal { bypassed: true, .. }));
        assert_eq!(
            state.start(CompositionCommand::Capture, new_req, &assets).unwrap(),
            Some(old_req)
        );
        assert!(matches!(
            state,
            CompositionState::Capture { request, recapture: false, submitted: false } if request == new_req
        ));

        // Ticking on an Idle GPU must call gpu.capture() (not gpu.recapture(), which would fail on Idle).
        let mut gpu = CompositionGpu::default();
        assert_eq!(
            state.tick(Some(&mut gpu), &assets, Duration::from_millis(16), false, true, false),
            Ok(None)
        );
        assert_eq!(gpu.status(), CompositionGpuStatus::Pending);
    }

    #[test]
    fn click_finish_still_uses_gpu_path_and_respects_destination_readiness() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<Mesh>()
            .init_asset::<super::super::WorldSpriteMaterial>()
            .init_resource::<super::super::command_runtime::PendingScriptCommands>()
            .init_resource::<super::super::SceneSharedState>()
            .init_resource::<super::super::PendingCharacterShows>()
            .init_resource::<super::super::StageState>()
            .init_resource::<super::super::screen_ui::deferred_image::UploadedImages>()
            .add_message::<ScriptResponseMessage>()
            .add_message::<bevy::window::RequestRedraw>()
            .add_systems(Update, update);

        app.world_mut().spawn((
            Camera::default(),
            crate::render::camera::WorldCamera3d::test_marker(),
        ));
        let mut gpu = CompositionGpu::default();
        gpu.capture();
        gpu.mark_captured_for_test();
        app.insert_resource(gpu);

        // Also put HostSeekTarget in paused-at-destination state (paused_barrier = Some, current = None):
        // must NOT bypass!
        let mut host_seek = crate::runtime_control::HostSeekTarget::default();
        host_seek.paused_barrier = Some(crate::runtime_control::PausedLineBarrier {
            target_script: "click_finish.hks".into(),
            target_line: 1,
        });
        app.insert_resource(host_seek);

        let code = compile_story_bytecode(
            "click_finish.hks",
            "scene.revealComposition().time(500ms).await()",
        )
        .unwrap();
        let mut story = StoryRuntime::new(code).unwrap();
        let Some(StoryRuntimeEvent::TaskEffect { instance, .. }) = story.step().unwrap() else {
            panic!("expected reveal");
        };
        let request = ScriptRequestId(71);
        story.bind_effect_request(request, instance).unwrap();
        let mut runtime = ScriptRuntimeState::default();
        runtime.start_story(story);
        runtime.composition = CompositionState::Held(ScriptRequestId(70));
        let assets = app.world().resource::<AssetServer>().clone();
        runtime
            .composition
            .start(
                CompositionCommand::Reveal {
                    mask: None,
                    softness: 0.0,
                    duration: Duration::from_millis(500),
                    easing: Easing::Linear,
                },
                request,
                &assets,
            )
            .unwrap();
        // Even with click-finish requested (`finish = true`, `skip_bypass = false`),
        // direct tick must respect `destination_ready == false` and hold the GPU capture.
        {
            let mut gpu_res = app.world_mut().resource_mut::<CompositionGpu>();
            assert_eq!(
                runtime
                    .composition
                    .tick(Some(&mut gpu_res), &assets, Duration::from_millis(16), true, false, false),
                Ok(None)
            );
            assert_eq!(gpu_res.status(), CompositionGpuStatus::Captured);
            assert!(matches!(
                runtime.composition,
                CompositionState::Reveal { submitted: false, bypassed: false, .. }
            ));
        }

        // Now verify `update` with pending character restore + paused_barrier still holds GPU capture.
        app.world_mut()
            .resource_mut::<super::super::StageState>()
            .pending_character_restore
            .push(crate::state::SpriteSnapshot {
                id: "alice".into(),
                path: "characters/alice.png".into(),
                x: 0.0,
                y: 0.0,
                layer: 2.0,
                scale: 1.0,
                alpha: 1.0,
                rect: None,
                focused: false,
            });
        app.insert_resource(runtime);
        app.update();
        assert_eq!(app.world().resource::<CompositionGpu>().status(), CompositionGpuStatus::Captured);
        assert!(!app.world().resource::<CompositionGpu>().destination_ready());
        assert!(matches!(
            app.world().resource::<ScriptRuntimeState>().composition,
            CompositionState::Reveal { submitted: false, bypassed: false, .. }
        ));

        // Once destination is ready, GPU reveal submits normally.
        app.world_mut()
            .resource_mut::<super::super::StageState>()
            .pending_character_restore
            .clear();
        app.update();
        assert!(app.world().resource::<CompositionGpu>().destination_ready());
        assert_eq!(app.world().resource::<CompositionGpu>().status(), CompositionGpuStatus::Pending);
        assert!(matches!(
            app.world().resource::<ScriptRuntimeState>().composition,
            CompositionState::Reveal { submitted: true, bypassed: false, .. }
        ));
    }

    #[test]
    fn held_bypassed_cancel_and_save_guard() {
        let mut runtime = ScriptRuntimeState::default();
        let owner = ScriptRequestId(81);
        runtime.composition = CompositionState::HeldBypassed(Some(owner));
        assert!(runtime.composition.active());
        assert!(runtime.composition.is_held());
        assert_eq!(runtime.composition.request(), None);
        let scene = crate::state::SceneSharedState::default();
        assert!(crate::script::story::capture_runtime_save(&runtime, &scene).is_err());
        runtime.composition.cancel(ScriptRequestId(80));
        assert!(runtime.composition.active());
        runtime.composition.cancel(owner);
        assert!(!runtime.composition.active());
    }
}
