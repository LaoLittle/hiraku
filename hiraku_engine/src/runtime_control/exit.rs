use bevy::prelude::*;

use crate::storage::StorageTask;

/// Last-stage persistence gate. Host exit interceptors run before this set;
/// platform termination runs after it. The final AppExit retains error priority.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct RuntimeExitSystems;

#[derive(Resource, Default)]
pub(crate) struct ExitDrain {
    pending: Option<AppExit>,
    task: Option<StorageTask<()>>,
    suspend: Option<(String, crate::state::SaveGameData)>,
    screenshot: Option<Entity>,
    image: Option<Image>,
    screenshot_frames: u16,
    released: bool,
}

impl ExitDrain {
    pub(crate) fn is_pending(&self) -> bool {
        self.pending.is_some() || self.released
    }
}

pub(super) fn install(app: &mut App) {
    app.add_message::<AppExit>()
        .init_resource::<ExitDrain>()
        .add_systems(Last, (guard_exit, complete_exit).chain()
            .after(bevy::window::exit_on_all_closed)
            .after(bevy::window::exit_on_primary_closed)
            .in_set(RuntimeExitSystems));
}

fn guard_exit(mut messages: ResMut<Messages<AppExit>>, mut state: ResMut<ExitDrain>) {
    if state.released || messages.is_empty() {
        return;
    }
    for request in messages.drain() {
        if !state.pending.as_ref().is_some_and(AppExit::is_error) {
            state.pending = Some(request);
        }
    }
}

fn complete_exit(
    mut state: ResMut<ExitDrain>,
    mut exit: MessageWriter<AppExit>,
    mut redraw: crate::redraw::Redraw,
    mut commands: Commands,
    canvas: Option<Res<crate::HirakuCanvas>>,
    runtime: Option<Res<crate::script::story::ScriptRuntimeState>>,
    shared: Option<Res<crate::state::SceneSharedState>>,
    history: Option<Res<crate::scene::DialogueHistoryState>>,
    pending: Option<Res<crate::scene::PendingScriptCommands>>,
) {
    if state.pending.is_none() {
        return;
    }
    if state.task.is_none() && state.suspend.is_none() {
        // Capture synchronously at Last after scene reconciliation; don't let
        // another frame advance the story or dispose a pending dialogue/choice.
        let suspend = match (runtime, shared, history, pending) {
            (Some(runtime), Some(shared), Some(history), Some(pending)) if !state.pending.as_ref().is_some_and(AppExit::is_error) => {
                if let Some(slot) = runtime.story().and_then(|s| s.suspend_slot()) {
                    crate::scene::suspend::capture(&runtime, &shared, &history, &pending)
                        .map(|save| save.map(|save| (slot.to_owned(), save))).map_err(|e| e.to_string())
                } else { Ok(None) }
            }
            _ => Ok(None),
        };
        match suspend {
            Ok(Some(save)) => {
                state.suspend = Some(save);
                if let Some(canvas) = canvas {
                    use bevy::render::view::screenshot::{Screenshot, ScreenshotCaptured};
                    let entity = commands.spawn(Screenshot::image(canvas.image.clone())).observe(
                        |event: On<ScreenshotCaptured>, mut drain: ResMut<ExitDrain>| {
                            if drain.screenshot == Some(event.entity) {
                                drain.screenshot = None;
                                drain.image = Some(event.image.clone());
                                hiraku_storage::notify_runtime();
                            }
                        }
                    ).id();
                    state.screenshot = Some(entity);
                }
            }
            Ok(None) => state.task = Some(exit_task(Ok(None), None)),
            Err(error) => state.task = Some(exit_task(Err(error), None)),
        }
    }
    if let Some(entity) = state.screenshot {
        // Render-enabled hosts keep the primary window alive until AppExit.
        // A lost device must not prevent saving gameplay or closing the app.
        state.screenshot_frames += 1;
        if state.screenshot_frames < 180 {
            redraw.request();
            return;
        }
        commands.entity(entity).try_despawn();
        state.screenshot = None;
        warn!("exit thumbnail readback timed out; preserving the playable checkpoint without an image");
    }
    if let Some(save) = state.suspend.take() {
        let image = state.image.take();
        state.task = Some(exit_task(Ok(Some(save)), image));
    }
    if let Some(result) = state.task.as_mut().and_then(StorageTask::take) {
        state.task = None;
        if let Err(error) = result {
            error!("persistent storage failed while exiting: {error}");
            if !state.pending.as_ref().is_some_and(AppExit::is_error) {
                state.pending = Some(AppExit::error());
            }
        }
        state.released = true;
        #[cfg(target_arch = "wasm32")]
        crate::storage_worker::shutdown();
        exit.write(state.pending.take().expect("pending exit"));
    } else if !hiraku_storage::has_runtime_waker() {
        // Existing polling hosts need another frame; reactive hosts use the
        // result-first completion wake instead of continuously redrawing.
        redraw.request();
    }
}

fn exit_task(suspend: Result<Option<(String, crate::state::SaveGameData)>, String>, image: Option<Image>) -> StorageTask<()> {
    StorageTask::spawn(async move {
        hiraku_storage::wait_for_durability().await.map_err(|error| error.to_string())?;
        if let Some((slot, save)) = suspend? {
            crate::scene::save_preview::publish_suspend(&slot, save, image).await?;
        }
        Ok(())
    })
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
