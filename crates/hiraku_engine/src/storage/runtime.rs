use bevy::prelude::*;
use hiraku_storage::RuntimeStorageStatus;
use std::time::Duration;

const PROFILE_FLUSH_DEBOUNCE: Duration = Duration::from_millis(350);

#[derive(Default)]
pub(crate) struct ProfileFlushState {
    last_mutation_seq: u64,
    elapsed_since_mutation: Duration,
    was_fast_forward_held: bool,
}

pub(crate) fn initialize_runtime_storage(config: Res<crate::RuntimeLaunchConfig>) {
    if let Some(root) = &config.storage_root {
        let _ = std::fs::create_dir_all(root);
        super::set_storage_base_path(Some(root.clone()));
    }
    initialize_runtime_storage_for_namespace(&config.storage_namespace);
}

pub(crate) fn initialize_runtime_storage_for_namespace(namespace: &str) {
    super::profile::install_pre_durability_flush();
    hiraku_storage::initialize_runtime(
        namespace,
        vec![
            super::save_storage(&super::save_root_path()),
            super::user_settings::settings_storage(),
            super::profile::backend().with_background_writes(),
        ],
    );
}

pub(crate) fn storage_ready() -> bool {
    hiraku_storage::live_runtime_status() == RuntimeStorageStatus::Ready
}

pub(crate) fn poll_runtime_storage(
    mut redraw: crate::redraw::Redraw,
    mut previous: Local<Option<RuntimeStorageStatus>>,
    mut flush_state: Local<ProfileFlushState>,
    time: Option<Res<Time>>,
    dialogue_state: Option<Res<crate::scene::DialogueState>>,
    frontend: Option<ResMut<crate::scene::FrontendState>>,
    mut pending_commands: Option<ResMut<crate::scene::PendingScriptCommands>>,
    mut host_control: Option<ResMut<crate::runtime_control::RuntimeControlStatus>>,
) {
    let fast_forward_held = dialogue_state
        .as_deref()
        .is_some_and(|state| state.fast_forward_held);
    let released_fast_forward = flush_state.was_fast_forward_held && !fast_forward_held;
    flush_state.was_fast_forward_held = fast_forward_held;

    if super::profile::is_dirty() {
        let seq = super::profile::mutation_seq();
        if flush_state.last_mutation_seq != seq {
            flush_state.last_mutation_seq = seq;
            flush_state.elapsed_since_mutation = Duration::ZERO;
        } else if !fast_forward_held {
            let delta = time.as_deref().map_or(Duration::ZERO, Time::delta);
            flush_state.elapsed_since_mutation =
                flush_state.elapsed_since_mutation.saturating_add(delta);
        }

        if fast_forward_held {
            flush_state.elapsed_since_mutation = Duration::ZERO;
        } else if released_fast_forward
            || flush_state.elapsed_since_mutation >= PROFILE_FLUSH_DEBOUNCE
        {
            flush_state.elapsed_since_mutation = Duration::ZERO;
            if let Err(error) = super::profile::flush() {
                warn!("failed to flush coalesced profile edits: {error}");
            }
        } else {
            let remaining = PROFILE_FLUSH_DEBOUNCE
                .saturating_sub(flush_state.elapsed_since_mutation);
            redraw.request_after(remaining);
        }
    } else {
        flush_state.elapsed_since_mutation = Duration::ZERO;
        flush_state.last_mutation_seq = super::profile::mutation_seq();
    }

    let preparing_queries = super::ui_queries::poll();
    let status = hiraku_storage::runtime_status();
    if (preparing_queries || !matches!(status, RuntimeStorageStatus::Ready | RuntimeStorageStatus::Failed(_)))
        && !hiraku_storage::has_runtime_waker()
    {
        redraw.request();
    }
    if let RuntimeStorageStatus::Failed(error) = &status
        && let Some(queue) = pending_commands.as_deref_mut()
        && queue.has_host_navigation()
    {
        let msg = format!("Persistent storage failed: {error}");
        queue.fail_queued_host_navigations(&msg);
        if let Some(ctrl) = host_control.as_deref_mut() {
            ctrl.restart = crate::runtime_control::RestartState::Failed;
            if ctrl.last_error.is_none() {
                ctrl.last_error = Some(msg);
            }
        }
        redraw.request();
    }
    if previous.as_ref() == Some(&status) {
        return;
    }
    if let RuntimeStorageStatus::Failed(error) = &status {
        crate::script::emit_script_diagnostic("Persistent storage failed; runtime input is paused", error);
        if let Some(mut frontend) = frontend {
            frontend.notice = Some(format!("Storage failed: {error}"));
        }
        redraw.request();
    } else if status == RuntimeStorageStatus::Ready {
        if previous.as_ref() == Some(&RuntimeStorageStatus::Writing) {
            debug!("persistent storage transaction completed");
        }
        redraw.request();
    }
    *previous = Some(status);
}
