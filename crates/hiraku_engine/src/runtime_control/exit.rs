use bevy::prelude::*;

use crate::storage::StorageTask;

/// Last-stage persistence gate. Host exit interceptors run before this set;
/// platform termination runs after it. The final AppExit retains error priority.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct RuntimeExitSystems;

#[derive(Resource, Default)]
pub(crate) struct ExitDrain {
    pending: Option<AppExit>,
    pending_session_exit: bool,
    skip_suspend: bool,
    session_drained_grace: u8,
    task: Option<StorageTask<()>>,
    suspend: Option<(String, crate::state::SaveGameData)>,
    screenshot: Option<Entity>,
    image: Option<Image>,
    screenshot_frames: u16,
    released: bool,
}

impl ExitDrain {
    pub(crate) fn is_pending(&self) -> bool {
        self.pending.is_some() || self.pending_session_exit || self.released
    }

    pub(crate) fn request_session_exit(&mut self, policy: super::RuntimeExitPolicy) {
        if self.released {
            return;
        }
        self.session_drained_grace = 0;
        self.pending_session_exit = true;
        if policy == super::RuntimeExitPolicy::ExitApplication
            && !self.pending.as_ref().is_some_and(AppExit::is_error)
        {
            self.pending = Some(AppExit::Success);
        }
    }
}

pub(crate) fn clear_world(world: &mut World) {
    let screenshot = world
        .get_resource_mut::<ExitDrain>()
        .and_then(|mut drain| {
            let screenshot = drain.screenshot.take();
            *drain = ExitDrain::default();
            screenshot
        });
    if let Some(entity) = screenshot
        && let Ok(entity_mut) = world.get_entity_mut(entity)
    {
        entity_mut.despawn();
    }
}

pub(super) fn install(app: &mut App) {
    app.add_message::<AppExit>()
        .add_message::<super::HirakuExit>()
        .init_resource::<ExitDrain>()
        .add_systems(Last, (guard_exit, complete_exit).chain()
            .after(bevy::window::exit_on_all_closed)
            .after(bevy::window::exit_on_primary_closed)
            .in_set(RuntimeExitSystems));
}

fn guard_exit(mut messages: ResMut<Messages<AppExit>>, mut state: ResMut<ExitDrain>) {
    if state.released {
        return;
    }
    if messages.is_empty() {
        state.session_drained_grace = state.session_drained_grace.saturating_sub(1);
        return;
    }
    if state.session_drained_grace > 0 && state.pending.is_none() && !state.pending_session_exit {
        state.session_drained_grace = 0;
        let _ = crate::storage::profile::flush();
        if !crate::storage::profile::is_dirty()
            && matches!(
                hiraku_storage::runtime_status(),
                hiraku_storage::RuntimeStorageStatus::Ready
                    | hiraku_storage::RuntimeStorageStatus::Uninitialized
            )
        {
            state.released = true;
            #[cfg(target_arch = "wasm32")]
            crate::storage_worker::shutdown();
            return;
        }
        state.skip_suspend = true;
    }
    for request in messages.drain() {
        if !state.pending.as_ref().is_some_and(AppExit::is_error) {
            state.pending = Some(request);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn complete_exit(
    mut state: ResMut<ExitDrain>,
    mut exit: MessageWriter<AppExit>,
    mut hiraku_exit: MessageWriter<super::HirakuExit>,
    mut redraw: crate::redraw::Redraw,
    mut commands: Commands,
    canvas: Option<Res<crate::HirakuCanvas>>,
    runtime: Option<Res<crate::script::story::ScriptRuntimeState>>,
    shared: Option<Res<crate::state::SceneSharedState>>,
    history: Option<Res<crate::scene::DialogueHistoryState>>,
    pending: Option<Res<crate::scene::PendingScriptCommands>>,
) {
    if state.pending.is_none() && !state.pending_session_exit {
        return;
    }
    if state.task.is_none() && state.suspend.is_none() {
        let _ = crate::storage::profile::flush();
        // Capture synchronously at Last after scene reconciliation; don't let
        // another frame advance the story or dispose a pending dialogue/choice.
        let allow_suspend = !state.skip_suspend
            && !state.pending.as_ref().is_some_and(AppExit::is_error);
        let suspend = match (runtime, shared, history, pending) {
            (Some(runtime), Some(shared), Some(history), Some(pending)) if allow_suspend => {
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
        state.skip_suspend = false;
        state.screenshot_frames = 0;
        state.image = None;
        if let Err(error) = result {
            error!("persistent storage failed while exiting: {error}");
            if state.pending.is_some() && !state.pending.as_ref().is_some_and(AppExit::is_error) {
                state.pending = Some(AppExit::error());
            }
        }
        let emit_session_exit = std::mem::take(&mut state.pending_session_exit);
        if emit_session_exit {
            hiraku_exit.write(super::HirakuExit);
            redraw.request();
        }
        if let Some(app_exit) = state.pending.take() {
            state.released = true;
            #[cfg(target_arch = "wasm32")]
            crate::storage_worker::shutdown();
            exit.write(app_exit);
        } else if emit_session_exit {
            state.session_drained_grace = 1;
        }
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
