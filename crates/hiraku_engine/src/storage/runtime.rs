use bevy::prelude::*;
use hiraku_storage::RuntimeStorageStatus;

pub(crate) fn initialize_runtime_storage(config: Res<crate::RuntimeLaunchConfig>) {
    if let Some(root) = &config.storage_root {
        let _ = std::fs::create_dir_all(root);
        super::set_storage_base_path(Some(root.clone()));
    }
    initialize_runtime_storage_for_namespace(&config.storage_namespace);
}

pub(crate) fn initialize_runtime_storage_for_namespace(namespace: &str) {
    hiraku_storage::initialize_runtime(
        namespace,
        vec![
            super::save_storage(&super::save_root_path()),
            super::user_settings::settings_storage(),
            super::profile::backend(),
        ],
    );
}

pub(crate) fn storage_ready() -> bool {
    hiraku_storage::runtime_status() == RuntimeStorageStatus::Ready
}

pub(crate) fn poll_runtime_storage(
    mut redraw: crate::redraw::Redraw,
    mut previous: Local<Option<RuntimeStorageStatus>>,
    frontend: Option<ResMut<crate::scene::FrontendState>>,
    mut pending_commands: Option<ResMut<crate::scene::PendingScriptCommands>>,
    mut host_control: Option<ResMut<crate::runtime_control::RuntimeControlStatus>>,
) {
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
