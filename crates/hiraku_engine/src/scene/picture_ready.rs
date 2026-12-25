//! A readiness observer never owns the picture, its animation or its decoder.
use std::sync::atomic::{AtomicBool, Ordering};

use bevy::{prelude::*, render::{Extract, ExtractSchedule, RenderApp, render_asset::RenderAssets, texture::GpuImage}};
use hiraku_video::{VideoPlaybackState, VideoPlayer};
use super::{SceneSharedState, ScriptRequestId, ScriptResponse, ScriptResponseMessage, ScriptRuntimeState,
    command_runtime::PendingScriptCommands, effect_wait::SceneEffectOwners, pictures::PictureState, video_pictures::VideoPicture};

#[derive(Component)]
pub(crate) struct PictureReadyWait {
    id: String,
    show_key: String,
    show_owner: Option<ScriptRequestId>,
    done: ScriptRequestId,
}

#[derive(Component)]
struct StaticTextures {
    images: [Option<Handle<Image>>; 3],
    uploaded: AtomicBool,
}

impl StaticTextures {
    fn confirm(&self, mut prepared: impl FnMut(&Handle<Image>) -> bool) {
        if self.images.iter().flatten().all(&mut prepared) {
            self.uploaded.store(true, Ordering::Release);
        }
    }
}

pub(crate) fn install(app: &mut App) {
    app.add_systems(Update, complete.after(super::pictures::sync_pictures)
        .after(hiraku_video::VideoPlaybackSystems)
        .in_set(crate::RuntimePhase::Animate).in_set(crate::HirakuRuntimeSystems));
    if let Some(render) = app.get_sub_app_mut(RenderApp) {
        render.add_systems(ExtractSchedule, confirm_static_uploads);
    }
}

fn confirm_static_uploads(waits: Extract<Query<&StaticTextures>>, gpu: Res<RenderAssets<GpuImage>>) {
    for wait in waits.iter() {
        wait.confirm(|handle| gpu.get(handle).is_some());
    }
}

pub(super) fn observe(commands: &mut Commands, assets: &AssetServer, id: String, picture: &PictureState,
    clip_mask: Option<&str>, done: ScriptRequestId) {
    let textures = picture.video.is_none().then(|| StaticTextures {
        images: [Some(crate::texture::load_static_image(assets, picture.path.clone())),
            picture.dissolve.as_ref().map(|d| super::pictures::load_dissolve_image(assets, &d.path)),
            clip_mask.map(|path| crate::texture::load_static_image(assets, path))],
        uploaded: AtomicBool::new(false),
    });
    // Show ownership is assigned by deferred commands. Capture it in that same
    // sequence; a later same-name replacement must not satisfy this observer.
    commands.queue(move |world: &mut World| {
        let show_key = format!("picture-show:{id}");
        let show_owner = world.resource::<SceneEffectOwners>().0.get(&show_key).copied();
        let mut entity = world.spawn(PictureReadyWait { id, show_key, show_owner, done });
        if let Some(textures) = textures { entity.insert(textures); }
    });
}

pub(super) fn cancel(world: &mut World, request: ScriptRequestId) {
    let entity = world.query::<(Entity, &PictureReadyWait)>().iter(world)
        .find_map(|(entity, wait)| (wait.done == request).then_some(entity));
    if let Some(entity) = entity { world.despawn(entity); }
}

#[derive(Debug, PartialEq, Eq)]
enum Progress { Pending, Uploaded, Superseded }

fn video_progress(status: Option<(&VideoPlaybackState, bool)>) -> Result<Progress, &str> {
    match status {
        Some((VideoPlaybackState::Failed(error), _)) => Err(error),
        Some((VideoPlaybackState::Skipped, _)) => Ok(Progress::Superseded),
        Some((_, true)) => Ok(Progress::Uploaded),
        Some((VideoPlaybackState::Finished, false)) => Err("playback ended without uploading a frame"),
        _ => Ok(Progress::Pending),
    }
}

fn complete(mut commands: Commands, mut runtime: ResMut<ScriptRuntimeState>, mut pending: ResMut<PendingScriptCommands>,
    shared: Res<SceneSharedState>, owners: Res<SceneEffectOwners>, waits: Query<(Entity, &PictureReadyWait, Option<&StaticTextures>)>,
    videos: Query<&VideoPicture>, player: Res<VideoPlayer>, assets: Res<AssetServer>,
    device: Option<Res<bevy::render::renderer::RenderDevice>>,
    mut responses: MessageWriter<ScriptResponseMessage>, mut redraw: crate::redraw::Redraw) {
    for (entity, wait, textures) in &waits {
        if !runtime.owns_request(wait.done) {
            commands.entity(entity).try_despawn();
            continue;
        }
        let progress = match shared.0.pictures.get(&wait.id) {
            Some(picture) if owners.0.get(&wait.show_key).copied() == wait.show_owner => {
                if let Some(textures) = textures {
                    match textures.images.iter().flatten().find_map(|handle| match assets.load_state(handle.id()) {
                        bevy::asset::LoadState::Failed(error) => Some(format!("{:?}: {error}", handle.path())),
                        _ => None,
                    }) {
                        Some(error) => Err(error),
                        None if textures.uploaded.load(Ordering::Acquire) => Ok(Progress::Uploaded),
                        None if device.is_none() => Err("picture renderer is unavailable".into()),
                        None => Ok(Progress::Pending),
                    }
                } else {
                    video_progress(videos.iter().find_map(|video| video.status(&wait.id, picture, &player)))
                        .map_err(|error| format!("{}: {error}", picture.path))
                }
            }
            _ => Ok(Progress::Superseded),
        };
        match progress {
            Ok(Progress::Pending) => { redraw.request(); continue; }
            Ok(Progress::Uploaded) => { responses.write(ScriptResponseMessage { request: wait.done, response: ScriptResponse::Continue }); }
            Ok(Progress::Superseded) => {
                if let Err(error) = runtime.supersede_effect_request(wait.done) {
                    runtime.fail(format!("picture readiness replacement failed: {error}"));
                    pending.discard_failed_story_commands();
                }
            }
            Err(error) => {
                runtime.fail(format!("picture `{}` readiness failed: {error}", wait.id));
                pending.discard_failed_story_commands();
            }
        }
        commands.entity(entity).try_despawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_start_pause_and_end_do_not_stand_in_for_upload() {
        for state in [VideoPlaybackState::Playing, VideoPlaybackState::Paused] {
            assert_eq!(video_progress(Some((&state, false))), Ok(Progress::Pending));
            assert_eq!(video_progress(Some((&state, true))), Ok(Progress::Uploaded));
        }
        assert!(video_progress(Some((&VideoPlaybackState::Finished, false))).is_err());
        assert_eq!(video_progress(Some((&VideoPlaybackState::Failed("bad packet".into()), true))), Err("bad packet"));
        assert_eq!(video_progress(Some((&VideoPlaybackState::Skipped, false))), Ok(Progress::Superseded));
    }

    #[test]
    fn static_readiness_requires_the_texture_and_each_authored_mask() {
        let mut assets = Assets::<Image>::default();
        let handles = std::array::from_fn(|_| Some(assets.add(Image::default())));
        let wait = StaticTextures { images: handles, uploaded: AtomicBool::new(false) };
        for missing in wait.images.iter().flatten() {
            wait.confirm(|handle| handle != missing);
            assert!(!wait.uploaded.load(Ordering::Acquire));
        }
        wait.confirm(|handle| assets.contains(handle.id()));
        assert!(wait.uploaded.load(Ordering::Acquire));
    }

    #[test]
    fn cancelling_one_observer_leaves_sibling_observers_and_show_owner_intact() {
        let mut world = World::new();
        let key = "picture-show:intro".to_owned();
        let mut owners = SceneEffectOwners::default();
        owners.0.insert(key.clone(), ScriptRequestId(1));
        world.insert_resource(owners);
        let [first, second] = [2, 3].map(|request| world.spawn(PictureReadyWait {
            id: "intro".into(), show_key: key.clone(), show_owner: Some(ScriptRequestId(1)), done: ScriptRequestId(request),
        }).id());
        cancel(&mut world, ScriptRequestId(2));
        assert!(world.get_entity(first).is_err());
        assert!(world.get::<PictureReadyWait>(second).is_some());
        assert_eq!(world.resource::<SceneEffectOwners>().0[&key], ScriptRequestId(1));
    }
}
