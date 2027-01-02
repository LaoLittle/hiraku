use super::{MutationInput, PendingSlotMutation, enqueue};
use crate::{
    runtime_control::ExitDrain,
    scene::{DialogueHistoryState, FrontendState},
    script::{story::{RuntimeGeneration, ScriptRequestId, ScriptRuntimeState}},
    state::SceneSharedState,
    storage::StorageError,
};
use bevy::{
    prelude::*,
    render::view::screenshot::{Screenshot, ScreenshotCaptured},
};

enum Thumbnail {
    Prepared(Vec<u8>),
    Canvas(bevy::camera::ImageRenderTarget),
}

pub(super) struct SnapshotRequest {
    generation: RuntimeGeneration,
    thumbnail: Thumbnail,
}

fn request(
    commands: &mut Commands,
    slot: String,
    title: String,
    runtime: &ScriptRuntimeState,
    done: Option<ScriptRequestId>,
    thumbnail: Thumbnail,
) -> Result<(), StorageError> {
    let _ = crate::storage::profile::flush();
    let mut pending = PendingSlotMutation::admit(slot, crate::storage::save_root_path(), done)?;
    pending.title = title;
    pending.snapshot = Some(SnapshotRequest {
        generation: runtime.generation(),
        thumbnail,
    });
    // Admission reserves the sequence and Writing barrier now; source state is
    // sampled only after this frame's commands, animation and reconciliation.
    enqueue(commands, pending);
    Ok(())
}

pub(crate) fn request_runtime_save(
    commands: &mut Commands,
    slot: String,
    title: String,
    runtime: &ScriptRuntimeState,
    thumbnail: Vec<u8>,
) -> Result<(), StorageError> {
    request(
        commands,
        slot,
        title,
        runtime,
        None,
        Thumbnail::Prepared(thumbnail),
    )
}

pub(crate) fn request_story_save(
    commands: &mut Commands,
    canvas: &crate::HirakuCanvas,
    slot: String,
    runtime: &ScriptRuntimeState,
    done: ScriptRequestId,
) -> Result<(), StorageError> {
    request(
        commands,
        slot,
        String::new(),
        runtime,
        Some(done),
        Thumbnail::Canvas(canvas.image_render_target()),
    )
}

pub(crate) fn capture_snapshots(
    mut commands: Commands,
    mut pending: Query<(Entity, &mut PendingSlotMutation)>,
    mut runtime: ResMut<ScriptRuntimeState>,
    shared: Res<SceneSharedState>,
    history: Res<DialogueHistoryState>,
    mut frontend: ResMut<FrontendState>,
    script_commands: Option<Res<crate::scene::PendingScriptCommands>>,
    canvas: Option<Res<crate::HirakuCanvas>>,
    exit: Option<Res<ExitDrain>>,
) {
    for (entity, mut capture) in &mut pending {
        let Some(request) = capture.snapshot.as_ref() else {
            continue;
        };
        if request.generation != runtime.generation()
            || !capture.is_active(&runtime)
            || exit.as_ref().is_some_and(|exit| exit.is_pending())
        {
            capture.cancel();
            commands.entity(entity).try_despawn();
            continue;
        }
        let suspend_slot = capture.done.is_none() && script_commands.is_some()
            && runtime.story().and_then(|story| story.suspend_slot()) == Some(capture.slot.as_str());
        if shared.0.exit_crossfade_pending && !suspend_slot {
            // Keep the live request (and its cancellation/generation checks)
            // until the saved appearance is representable. Placement alone is
            // not a barrier; it is serialized with the exit.
            continue;
        }
        let request = capture.snapshot.take().expect("active snapshot request");
        runtime.synchronize_input_mode(&shared.0.input_mode);
        let data = if let Some(done) = capture.done {
            crate::script::story::capture_runtime_storage_save(&runtime, &shared, &history, done)
        } else if suspend_slot
            && let Some(script_commands) = script_commands.as_deref()
        {
            match crate::scene::suspend::capture(&runtime, &shared, &history, script_commands) {
                Ok(Some(save)) => Ok(save),
                Ok(None) => {
                    // No settled gameplay yet. Keep the previous valid slot.
                    capture.cancel();
                    commands.entity(entity).try_despawn();
                    continue;
                }
                Err(error) => Err(error),
            }
        } else {
            crate::script::story::capture_runtime_save_with_history(&runtime, &shared, &history)
        };
        let mut data = match data {
            Ok(data) => data,
            Err(error) => {
                capture.fail(&mut runtime, &mut frontend, error.to_string());
                commands.entity(entity).try_despawn();
                continue;
            }
        };
        let thumbnail = match request.thumbnail {
            Thumbnail::Prepared(png) if png.is_empty()
                && runtime.story().and_then(|story| story.suspend_slot()) == Some(capture.slot.as_str()) =>
                match canvas.as_deref() {
                    Some(canvas) => Thumbnail::Canvas(canvas.image_render_target()),
                    None => Thumbnail::Prepared(png),
                },
            other => other,
        };
        match thumbnail {
            Thumbnail::Prepared(png) => {
                data.thumbnail_png = png;
                capture.input = Some(MutationInput::Save(data));
            }
            Thumbnail::Canvas(target) => {
                capture.input = Some(MutationInput::Save(data));
                let screenshot_target = canvas
                    .as_deref()
                    .filter(|current| current.image == target.handle)
                    .map_or(target, crate::HirakuCanvas::image_render_target);
                let screenshot = commands
                    .spawn(Screenshot(bevy::camera::RenderTarget::Image(
                        screenshot_target,
                    )))
                    .observe(
                        move |event: On<ScreenshotCaptured>,
                              mut captures: Query<&mut PendingSlotMutation>,
                              runtime: Res<ScriptRuntimeState>| {
                            if let Ok(mut capture) = captures.get_mut(entity)
                                && capture.is_active(&runtime)
                            {
                                capture.accept_screenshot(event.entity, &event.image);
                            }
                        },
                    )
                    .id();
                capture.screenshot = Some(screenshot);
            }
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32"), not(target_os = "android")))]
mod tests;
