//! ECS-owned completion predicates for scene effects without a dedicated token.
use crate::scene::{SceneSharedState, ScriptRequestId, ScriptResponse, ScriptResponseMessage, ScriptRuntimeState, StageState};
use bevy::prelude::*;

fn video_show_busy(looping: bool, status: Option<(&hiraku_video::VideoPlaybackState, bool)>) -> bool {
    use hiraku_video::VideoPlaybackState as V;
    match status {
        Some((V::Finished | V::Skipped | V::Failed(_), _)) => false,
        Some((_, uploaded)) => !looping || !uploaded,
        _ => true,
    }
}

#[cfg(test)]
mod video_wait_tests {
    use super::video_show_busy;
    use hiraku_video::VideoPlaybackState as V;

    #[test]
    fn looping_video_joins_entrance_not_endless_playback() {
        assert!(video_show_busy(true, None));
        for state in [V::Loading, V::Playing, V::Paused] {
            assert!(video_show_busy(true, Some((&state, false))));
        }
        assert!(!video_show_busy(true, Some((&V::Playing, true))));
        assert!(!video_show_busy(true, Some((&V::Paused, true))));
    }

    #[test]
    fn one_shot_waits_for_completion_or_cancellation() {
        assert!(video_show_busy(false, Some((&V::Playing, true))));
        assert!(!video_show_busy(false, Some((&V::Finished, true))));
        assert!(!video_show_busy(false, Some((&V::Skipped, false))));
        assert!(!video_show_busy(
            false,
            Some((&V::Failed("decode failed".into()), false))
        ));
    }
}

#[derive(Debug, Clone)]
pub(crate) enum SceneEffect {
    Spatial(crate::stage::runtime::StageRuntimeCommand),
    Picture(super::pictures::PictureCommand),
    HideCharacter(Option<String>),
}

#[derive(Resource, Default)]
pub(crate) struct SceneEffectOwners(
    pub(crate) std::collections::BTreeMap<String, ScriptRequestId>,
    pub(crate) std::collections::BTreeMap<String, ScriptRequestId>,
    // An exit joins the motion lane but also writes the fade. Track that
    // second lane without changing legacy await, supersession or cancel.
    pub(super) std::collections::BTreeMap<String, ScriptRequestId>,
);

impl SceneEffectOwners {
    pub(crate) fn owns_hide(&self, actor: &str, request: ScriptRequestId) -> bool {
        self.1.get(actor).into_iter().chain(self.1.get("")).copied().max() == Some(request)
    }
}

impl SceneEffect {
    pub(crate) fn key(&self) -> String {
        use super::pictures::PictureCommand as P;
        use crate::stage::runtime::StageRuntimeCommand as S;
        match self {
            Self::HideCharacter(actor) => format!("actor-hide:{actor:?}"),
            Self::Spatial(command) => match command {
                S::Open { .. } | S::Close { .. } => "stage-load".into(),
                S::Play { id, .. } => format!("stage-play:{id}"),
                S::Camera { id, view, .. } => format!("stage-camera:{id}:{view}"),
                S::Shake { id, view, .. } => format!("stage-shake:{id}:{view}"),
                S::View { id, view, .. } => format!("stage-view:{id}:{view}"),
                S::Place { id, actor, .. } => format!("stage-place:{id}:{actor}"),
                S::Clip { id, view, .. } => format!("stage-clip:{id}:{view}"),
                S::Effect { id, name, .. } => format!("stage-effect:{id}:{name}"),
                S::LightColor { id, name, .. } => format!("stage-light:{id}:{name}"),
            },
            Self::Picture(command) => match command {
                P::Show { id, .. } | P::Hide { id, .. } => format!("picture-show:{id}"),
                P::Exit { id, .. } | P::Transform { id, .. } | P::AnimateX { id, .. } | P::Oscillate { id, .. }
                    | P::StopMotion { id, .. } => format!("picture-motion:{id}"),
                P::Tint { id, .. } => format!("picture-tint:{id}"),
                P::Blur { id, .. } => format!("picture-blur:{id}"),
                P::Pivot { id, .. } => format!("picture-pivot:{id}"),
                P::StartJitter { id, .. } => format!("picture-jitter:{id}"),
                P::Noise { id, .. } => format!("picture-noise:{id}"),
                P::PostProcess { id, .. } => format!("picture-post:{id}"),
                P::Blend { id, .. } => format!("picture-blend:{id}"),
                P::Shader { id, .. } => format!("picture-shader:{id}"),
                P::Clear => "picture-clear".into(),
            },
        }
    }
}

#[derive(Component)]
pub(crate) struct SceneEffectWait {
    pub(crate) key: String,
    pub(crate) motion_key: Option<String>,
    pub(crate) effect: SceneEffect,
    pub(crate) done: ScriptRequestId,
    pub(super) click_applied: bool,
}

/// Sample the endpoint on this render frame, even if the operation was
/// submitted later than the click (a skipped group's next destination).
pub(crate) fn finish_clicked_pictures(
    runtime: Res<ScriptRuntimeState>, owners: Res<SceneEffectOwners>,
    mut shared: ResMut<SceneSharedState>, mut waits: Query<&mut SceneEffectWait>,
) {
    let Some(story) = runtime.story() else { return };
    for mut wait in &mut waits {
        if !wait.click_applied && let SceneEffect::Picture(command) = &wait.effect
            && story.click_finish_requested(wait.done) && owners.0.get(&wait.key) == Some(&wait.done)
        {
            use super::pictures::PictureCommand as P;
            let owns_fade = match command {
                P::Show { id, .. } | P::Hide { id, .. } => !owners.2.contains_key(id),
                P::Exit { id, .. } => owners.2.get(id) == Some(&wait.done),
                _ => false,
            };
            let owns_motion = matches!(command, P::Exit { .. })
                || wait.motion_key.as_ref().is_some_and(|key| owners.0.get(key) == Some(&wait.done));
            command.finish_timeline(&mut shared.0.pictures, owns_fade, owns_motion);
            wait.click_applied = true;
        }
    }
}

pub(crate) fn complete(
    mut commands: Commands,
    mut runtime: ResMut<ScriptRuntimeState>,
    mut pending: ResMut<super::command_runtime::PendingScriptCommands>,
    shared: Res<SceneSharedState>,
    spatial: Res<crate::stage::runtime::StageRuntime>,
    owners: Res<SceneEffectOwners>,
    stage: Res<StageState>,
    assets: Res<AssetServer>,
    groups: Query<&super::character_composite::CharacterGroup>,
    waits: Query<(Entity, &SceneEffectWait)>,
    videos: Query<&super::video_pictures::VideoPicture>,
    player: Res<hiraku_video::VideoPlayer>,
    mut responses: MessageWriter<ScriptResponseMessage>,
) {
    use super::pictures::PictureCommand as P;
    for (entity, wait) in &waits {
        if !runtime.owns_request(wait.done) {
            commands.entity(entity).try_despawn();
            continue;
        }
        if owners.0.get(&wait.key) != Some(&wait.done) {
            if let Err(error) = runtime.supersede_effect_request(wait.done) {
                runtime.fail(format!("effect replacement failed: {error}"));
                pending.discard_failed_story_commands();
            }
            commands.entity(entity).try_despawn();
            continue;
        }
        let busy = match &wait.effect {
            SceneEffect::Spatial(command) => {
                if let Some(error) = &spatial.error {
                    runtime.fail(format!("stage execution failed: {error}"));
                    pending.discard_failed_story_commands();
                    commands.entity(entity).try_despawn();
                    continue;
                }
                shared.0.spatial_stage.as_ref().map_or(matches!(command, crate::stage::runtime::StageRuntimeCommand::Open { .. }), |state| {
                    use crate::stage::runtime::StageRuntimeCommand;
                    match command {
                        StageRuntimeCommand::Close { .. } => false,
                        StageRuntimeCommand::Play { id, playback, .. } => {
                            state.id == *id
                                && (!spatial.ready(state)
                                    || state.animation.as_ref().is_some_and(|animation| {
                                        animation.id == *playback && !animation.completed
                                    }))
                        }
                        StageRuntimeCommand::Clip { id, .. }
                        | StageRuntimeCommand::LightColor { id, .. }
                        | StageRuntimeCommand::Effect { id, .. } => {
                            state.id == *id && !spatial.ready(state)
                        }
                        StageRuntimeCommand::Open { id, .. } | StageRuntimeCommand::Place { id, .. } => {
                            state.id == *id && !spatial.ready(state)
                        }
                        StageRuntimeCommand::Camera { id, view, name, .. } => {
                            state.id == *id
                                && (!spatial.ready(state)
                                    || state.views.get(view).is_some_and(|v| {
                                        v.request.as_ref().is_some_and(|r| &r.0 == name)
                                            || (v.camera_name.as_ref() == Some(name)
                                                && v.tween.is_some())
                                    }))
                        }
                        StageRuntimeCommand::Shake {
                            id, view, motion, ..
                        } => {
                            state.id == *id
                                && (!spatial.ready(state)
                                    || state.views.get(view).is_some_and(|v| {
                                        v.shake.as_ref().is_some_and(|s| s.motion == *motion)
                                    }))
                        }
                        StageRuntimeCommand::View { id, view, .. } => {
                            state.id == *id
                                && (!spatial.ready(state)
                                    || state.views.get(view).is_some_and(|v| v.fade.is_some()))
                        }
                    }
                })
            }
            SceneEffect::HideCharacter(actor) => {
                stage.character_roots.iter().any(|(name, root)| {
                    actor.as_ref().is_none_or(|id| id == name)
                        && owners.owns_hide(name, wait.done)
                        && groups.get(*root).is_ok_and(|group| group.is_hiding())
                })
            }
            SceneEffect::Picture(
                P::Clear | P::StopMotion { .. } | P::StartJitter { .. } | P::Noise { .. } | P::Pivot { .. } | P::PostProcess { .. } | P::Blend { .. } | P::Shader { .. },
            ) => false,
            SceneEffect::Picture(command) => {
                let (P::Show { id, .. }
                | P::Hide { id, .. }
                | P::Exit { id, .. }
                | P::Transform { id, .. }
                | P::AnimateX { id, .. }
                | P::Oscillate { id, .. }
                | P::Tint { id, .. }
                | P::Blur { id, .. }) = command
                else {
                    unreachable!()
                };
                if let Some(picture) = shared.0.pictures.get(id) {
                    let video_status = videos.iter().find_map(|video| video.status(id, picture, &player));
                    let handle = if picture.video.is_some() {
                        // The decoder owns the media after startup; AssetServer
                        // may have released its handle. Never reload it to poll.
                        None
                    } else {
                        Some(
                            crate::texture::load_static_image(&assets, picture.path.clone())
                                .untyped(),
                        )
                    };
                    if !matches!(command, P::Hide { .. } | P::Exit { .. }) {
                        let failure = match video_status {
                            Some((hiraku_video::VideoPlaybackState::Failed(error), _)) => Some(error.clone()),
                            _ => handle.as_ref().and_then(|handle| match assets.load_state(handle.id()) {
                                bevy::asset::LoadState::Failed(error) => Some(error.to_string()),
                                _ => None,
                            }),
                        };
                        if let Some(error) = failure {
                            runtime.fail(format!("picture `{id}` failed to load `{}`: {error}", picture.path));
                            pending.discard_failed_story_commands();
                            commands.entity(entity).try_despawn();
                            continue;
                        }
                    }
                    match command {
                        P::Show { .. } => {
                            picture.fade.is_some()
                                || (wait.motion_key.as_ref().is_some_and(|key| owners.0.get(key) == Some(&wait.done)) && picture.motion.is_some())
                                || if let Some(video) = &picture.video {
                                    video_show_busy(video.looping, video_status)
                                } else {
                                    handle.as_ref().is_some_and(|handle| {
                                        !assets.is_loaded_with_dependencies(handle.id())
                                    })
                                }
                        }
                        P::Hide { .. } => picture.fade.is_some(),
                        P::Exit { .. } => picture.motion.is_some(),
                        P::Blur { .. } => picture.blur_tween.is_some(),
                        P::Tint { .. } => picture.tint_tween.is_some(),
                        P::Transform { .. } | P::AnimateX { .. } | P::Oscillate { .. } => {
                            picture.motion.is_some()
                        }
                        P::Clear
                        | P::StopMotion { .. }
                        | P::StartJitter { .. }
                        | P::Noise { .. }
                        | P::PostProcess { .. }
                        | P::Blend { .. }
                        | P::Shader { .. }
                        | P::Pivot { .. } => false,
                    }
                } else {
                    false
                }
            }
        };
        if !busy {
            responses.write(ScriptResponseMessage {
                request: wait.done,
                response: ScriptResponse::Continue,
            });
            commands.entity(entity).try_despawn();
        }
    }
}
