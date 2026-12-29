use std::collections::BTreeMap;

use bevy::ecs::resource::Resource;
use serde::{Deserialize, Serialize};

use super::{story::{ScriptRequestId, ScriptResponse, ScriptResponseMessage}};
use crate::script::story_runtime::{EffectInstanceId, StoryRuntime};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RuntimeGeneration(u64);

impl Default for RuntimeGeneration {
    fn default() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .expect("runtime session identifier space exhausted"))
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub enum CameraEffectScope {
    Background,
    #[default]
    World,
    Canvas,
    Ui,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum CameraProjectionMode {
    #[default]
    Orthographic,
    Perspective,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PendingEntryCapture {
    pub(crate) generation: RuntimeGeneration,
    pub(crate) entry_script: String,
}

/// Outgoing `ScriptRuntimeState` metadata captured before a host project switch mutates runtime
/// generation / restore fences, enabling clean restoration (or clean standby reset if `Goto`
/// tore down the outgoing story before failing) on switch rollback.
#[derive(Clone)]
pub(crate) struct RuntimeSessionRollbackSnapshot {
    had_running_story: bool,
    was_failed_diagnostic: Option<String>,
    generation: RuntimeGeneration,
    current_script: Option<String>,
    replay: Option<super::replay::ReplayJournal>,
    replay_dialogue: String,
    ui_registry: BTreeMap<String, String>,
    mounted_ui_overlays: BTreeMap<String, crate::state::MountedUiOverlay>,
    entry_baseline: Option<std::sync::Arc<super::entry_baseline::ScriptEntryBaseline>>,
    pending_entry_capture: Option<PendingEntryCapture>,
}

#[derive(Default)]
enum SessionState {
    #[default]
    Idle,
    Running(StoryRuntime),
    Failed { story: Option<StoryRuntime>, diagnostic: String },
}

/// ECS transport and presentation state. The story exclusively owns request bindings.
#[derive(Default, Resource)]
pub(crate) struct ScriptRuntimeState {
    session: SessionState,
    generation: RuntimeGeneration,
    pub(crate) composition: crate::scene::composition::CompositionState,
    pub(crate) recovered_presentation: Option<super::replay_restore::RecoveredPresentation>,
    pub(crate) restore_batch_size: usize,
    /// Preparation runs separately; the live session remains intact until it succeeds.
    pub(crate) restore_pending: bool,
    /// Story loads transfer ownership only after asynchronous preparation succeeds.
    pub(crate) storage_load_pending: Option<(String, ScriptRequestId)>,
    /// In-memory checkpoint load requested by host command-list fast jump.
    pub(crate) host_checkpoint_load_pending: Option<crate::state::SaveGameData>,
    /// Set when an in-memory host checkpoint restore fails so `runtime_control` can fall back to full compile.
    pub(crate) host_checkpoint_load_failed: bool,
    /// Concurrent native mutations retain every owner until durable settlement.
    pub(crate) storage_write_pending: BTreeMap<ScriptRequestId, hiraku_storage::WriteQueued>,
    /// Reject the rest of a queued UI callback if its preceding slot mutation
    /// couldn't even prepare bytes (there is then no durable write receipt).
    pub(crate) ui_storage_failure_serial: u64,
    pub(crate) replay: Option<super::replay::ReplayJournal>,
    pub(crate) replay_dialogue: String,
    pub(crate) current_script: Option<String>,
    pub(crate) pending_ui_screen: Option<String>,
    pub(crate) pending_ui_arguments: Vec<crate::script::ui::UiPayload>,
    pub(crate) ui_registry: BTreeMap<String, String>,
    pub(crate) mounted_ui_overlays: BTreeMap<String, crate::state::MountedUiOverlay>,
    pub(crate) entry_baseline: Option<std::sync::Arc<super::entry_baseline::ScriptEntryBaseline>>,
    pub(crate) pending_entry_capture: Option<PendingEntryCapture>,
    pub(crate) response_inbox: BTreeMap<ScriptRequestId, ScriptResponse>,
    next_request_id: u64,
    failure_cleanup_pending: bool,
}

impl ScriptRuntimeState {
    pub(crate) fn generation(&self) -> RuntimeGeneration { self.generation }

    pub(crate) fn schedule_entry_capture(&mut self, entry_script: String) {
        self.entry_baseline = None;
        self.pending_entry_capture = Some(PendingEntryCapture {
            generation: self.generation,
            entry_script,
        });
    }

    pub(crate) fn entry_capture_pending(&self) -> bool {
        self.pending_entry_capture.is_some()
    }

    pub(crate) fn story(&self) -> Option<&StoryRuntime> {
        match &self.session { SessionState::Running(story) => Some(story), _ => None }
    }

    pub(crate) fn story_mut(&mut self) -> Option<&mut StoryRuntime> {
        match &mut self.session { SessionState::Running(story) => Some(story), _ => None }
    }

    pub(crate) fn initialize_input_mode(&mut self, mode: &crate::input::policy::InputMode) {
        if let SessionState::Running(story) = &mut self.session {
            story.initialize_input_mode(mode);
            story.synchronize_ui_roles(&self.ui_registry);
        }
    }

    pub(crate) fn synchronize_input_mode(&mut self, mode: &crate::input::policy::InputMode) {
        if let SessionState::Running(story) = &mut self.session {
            story.synchronize_input_mode(mode);
            story.synchronize_ui_roles(&self.ui_registry);
        }
    }

    pub(crate) fn acknowledge_input_mode(&mut self, mode: &crate::input::policy::InputMode) {
        match &mut self.session {
            SessionState::Running(story) | SessionState::Failed { story: Some(story), .. } =>
                story.acknowledge_input_mode(mode),
            _ => {}
        }
    }

    pub(crate) fn apply_role_update(
        &mut self, role: super::capabilities::ui_roles::UiRole, component: Option<std::sync::Arc<String>>,
    ) {
        match component {
            Some(component) => { self.ui_registry.insert(role.as_key().into(), component.as_ref().clone()); }
            None => { self.ui_registry.remove(role.as_key()); }
        }
    }

    pub(crate) fn take_scope_restorations(&mut self) -> impl Iterator<Item = super::capabilities::StoryEffect> + use<> {
        let story = match &mut self.session {
            SessionState::Running(story) | SessionState::Failed { story: Some(story), .. } => Some(story),
            _ => None,
        };
        story.map(StoryRuntime::take_scope_restorations).into_iter().flatten()
    }

    pub(crate) fn retained_story(&self) -> Option<&StoryRuntime> {
        match &self.session {
            SessionState::Running(story) | SessionState::Failed { story: Some(story), .. } => Some(story),
            _ => None,
        }
    }

    /// Transfer ownership without cancelling a suspended caller.
    pub(crate) fn take_story(&mut self) -> Option<StoryRuntime> {
        if !matches!(self.session, SessionState::Running(_)) { return None; }
        let SessionState::Running(story) = std::mem::take(&mut self.session) else { unreachable!() };
        Some(story)
    }

    /// Immediately invalidates any in-flight save-slot or checkpoint restoration from the outgoing
    /// session before a host restart or project switch queues its replacement `Navigate`.
    pub(crate) fn invalidate_pending_restores_for_host_transition(&mut self) {
        self.generation = RuntimeGeneration::default();
        self.restore_pending = false;
        self.recovered_presentation = None;
        self.restore_batch_size = 0;
        self.storage_load_pending = None;
        self.host_checkpoint_load_pending = None;
        self.host_checkpoint_load_failed = false;
        self.pending_entry_capture = None;
        self.response_inbox.clear();
    }

    /// Captures outgoing session metadata before a tentative project switch mutates `self`.
    pub(crate) fn snapshot_for_switch_rollback(
        &self,
    ) -> std::sync::Arc<dyn std::any::Any + Send + Sync> {
        std::sync::Arc::new(RuntimeSessionRollbackSnapshot {
            had_running_story: self.story().is_some(),
            was_failed_diagnostic: self.failure().map(str::to_owned),
            generation: self.generation,
            current_script: self.current_script.clone(),
            replay: self.replay.clone(),
            replay_dialogue: self.replay_dialogue.clone(),
            ui_registry: self.ui_registry.clone(),
            mounted_ui_overlays: self.mounted_ui_overlays.clone(),
            entry_baseline: self.entry_baseline.clone(),
            pending_entry_capture: self.pending_entry_capture.clone(),
        })
    }

    /// Restores outgoing `ScriptRuntimeState` metadata (or resets to clean `Idle` standby if the
    /// failed switch tore down the outgoing story during `Goto` cancellation) when rolling back an
    /// uncommitted project switch.
    pub(crate) fn restore_after_failed_switch(
        &mut self,
        opaque: &std::sync::Arc<dyn std::any::Any + Send + Sync>,
    ) {
        let Some(snap) = opaque
            .downcast_ref::<RuntimeSessionRollbackSnapshot>()
            .cloned()
        else {
            return;
        };
        self.restore_pending = false;
        self.recovered_presentation = None;
        self.restore_batch_size = 0;
        self.storage_load_pending = None;
        self.host_checkpoint_load_pending = None;
        self.host_checkpoint_load_failed = false;
        self.storage_write_pending.clear();
        self.pending_ui_screen = None;
        self.pending_ui_arguments.clear();
        self.response_inbox.clear();

        if snap.had_running_story && self.story().is_some() {
            self.generation = snap.generation;
            self.current_script = snap.current_script;
            self.replay = snap.replay;
            self.replay_dialogue = snap.replay_dialogue;
            self.ui_registry = snap.ui_registry;
            self.mounted_ui_overlays = snap.mounted_ui_overlays;
            self.entry_baseline = snap.entry_baseline;
            self.failure_cleanup_pending = false;
            if self.entry_baseline.is_none() {
                let entry_script = snap
                    .pending_entry_capture
                    .map(|c| c.entry_script)
                    .or_else(|| self.current_script.clone());
                self.pending_entry_capture = entry_script.map(|entry_script| PendingEntryCapture {
                    generation: self.generation,
                    entry_script,
                });
            } else {
                self.pending_entry_capture = None;
            }
        } else if let Some(diagnostic) = snap.was_failed_diagnostic {
            self.generation = RuntimeGeneration::default();
            self.current_script = snap.current_script;
            self.replay = snap.replay;
            self.replay_dialogue = snap.replay_dialogue;
            self.ui_registry = snap.ui_registry;
            self.mounted_ui_overlays = snap.mounted_ui_overlays;
            self.entry_baseline = snap.entry_baseline;
            self.pending_entry_capture = None;
            if !self.is_failed() {
                self.session = SessionState::Failed {
                    story: None,
                    diagnostic,
                };
            }
        } else {
            // Outgoing session was `Idle` standby (or `Goto` cancellation tore down the outgoing
            // story before failing): reset to a clean standby session with zero stale B state.
            self.session = SessionState::Idle;
            self.generation = RuntimeGeneration::default();
            self.composition = Default::default();
            self.current_script = None;
            self.replay = None;
            self.replay_dialogue.clear();
            self.ui_registry = snap.ui_registry;
            self.mounted_ui_overlays.clear();
            self.entry_baseline = None;
            self.pending_entry_capture = None;
            self.failure_cleanup_pending = snap.had_running_story;
        }
    }

    /// Only explicit successful replacement (including restore) recovers a failed session.
    pub(crate) fn start_story(&mut self, story: StoryRuntime) {
        self.replace_story(story);
    }

    fn replace_story(&mut self, story: StoryRuntime) {
        self.composition = Default::default();
        self.generation = RuntimeGeneration::default();
        self.restore_pending = false;
        self.storage_load_pending = None;
        self.host_checkpoint_load_pending = None;
        self.host_checkpoint_load_failed = false;
        self.storage_write_pending.clear();
        self.pending_ui_screen = None;
        self.pending_ui_arguments.clear();
        self.entry_baseline = None;
        self.pending_entry_capture = None;
        self.session = SessionState::Running(story);
        self.prune_removed_overlays();
        let inbox = std::mem::take(&mut self.response_inbox);
        for (request, response) in inbox {
            self.accept_response(ScriptResponseMessage { request, response });
        }
    }

    pub(crate) fn failure(&self) -> Option<&str> {
        match &self.session { SessionState::Failed { diagnostic, .. } => Some(diagnostic), _ => None }
    }

    pub(crate) fn is_failed(&self) -> bool { self.failure().is_some() }

    pub(crate) fn fail(&mut self, mut diagnostic: String) {
        if self.is_failed() { return; }
        if let Err(error) = self.cancel_pending_requests() {
            diagnostic.push_str(&format!("; cancellation failed: {error}"));
        }
        let story = self.take_story();
        self.restore_pending = false;
        self.storage_load_pending = None;
        self.host_checkpoint_load_pending = None;
        self.host_checkpoint_load_failed = false;
        self.storage_write_pending.clear();
        self.recovered_presentation = None;
        self.restore_batch_size = 0;
        self.pending_entry_capture = None;
        crate::script::emit_script_diagnostic("HKS session failed", &diagnostic);
        self.session = SessionState::Failed { story, diagnostic };
        self.failure_cleanup_pending = true;
    }

    pub(crate) fn needs_failure_cleanup(&self) -> bool { self.failure_cleanup_pending }

    pub(crate) fn take_failure_cleanup(&mut self) -> bool {
        std::mem::take(&mut self.failure_cleanup_pending)
    }

    pub(crate) fn foreground_wait_request(&self) -> Option<ScriptRequestId> {
        self.story().and_then(StoryRuntime::foreground_wait_request)
    }

    pub(crate) fn is_foreground_effect_request(&self, request: ScriptRequestId) -> bool {
        self.story().is_some_and(|story| story.is_foreground_effect_request(request))
    }

    pub(crate) fn pending_request(&self) -> Option<ScriptRequestId> {
        self.story().and_then(StoryRuntime::pending_request)
    }

    pub(crate) fn owns_request(&self, request: ScriptRequestId) -> bool {
        self.story().is_some_and(|story| story.owns_request(request))
    }

    /// A value button answers whichever boundary owns its screen: a choice takes
    /// an enabled option index, a typed `ui.open` takes a portable payload matching
    /// the expected modal result type. Validation happens before the screen consumes
    /// `waiting` so a rejected click never strands the active story boundary.
    pub(crate) fn button_response(&mut self, request: ScriptRequestId, value: &crate::state::StoredValue)
        -> Result<ScriptResponse, String> {
        if let Some(story) = self.story_mut() {
            if story.awaits_choice(request) {
                let valid = matches!(
                    value,
                    crate::state::StoredValue::Int(index)
                        if story.accepts_choice_response(&hiraku_script::Value::Int(*index))
                );
                if !valid {
                    return Err(
                        "choice button requires a valid enabled option index; the screen remains open"
                            .into(),
                    );
                }
                return Ok(ScriptResponse::Choice(value.clone()));
            }
            let payload = super::ui::UiPayload::from_stored(value)?;
            if !story.prepare_ui_response(request, &payload) {
                return Err(
                    "button result does not match the active modal invocation; the screen remains open"
                        .into(),
                );
            }
            return Ok(ScriptResponse::UiResult(payload));
        }
        super::ui::UiPayload::from_stored(value).map(ScriptResponse::UiResult)
    }

    pub(crate) fn consume_response(&mut self, request: ScriptRequestId, response: &ScriptResponse)
        -> Result<super::story_runtime::ResponseDisposition, super::story_runtime::StoryRuntimeError> {
        if self.story().is_none() { return Ok(super::story_runtime::ResponseDisposition::Stale); }
        if self.story().is_some_and(|story| story.owns_request(request)) {
            let disposition = self.story_mut().unwrap().consume_response(request, response)?;
            self.prune_removed_overlays();
            return Ok(disposition);
        }
        Ok(super::story_runtime::ResponseDisposition::Stale)
    }

    pub(crate) fn supersede_effect_request(&mut self, request: ScriptRequestId)
        -> Result<(), super::story_runtime::StoryRuntimeError> {
        if let Some(story) = self.story_mut() { story.supersede_effect_request(request)?; }
        self.prune_removed_overlays();
        Ok(())
    }
    pub(crate) fn settle_storage_write(&mut self) {
        let mut after = std::ops::Bound::Unbounded;
        loop {
            let settled = self.storage_write_pending.range((after, std::ops::Bound::Unbounded))
                .find_map(|(request, receipt)| {
                    if !self.owns_request(*request) { Some((*request, None)) }
                    else { receipt.try_result().map(|result| (*request, Some(result))) }
                });
            let Some((request, result)) = settled else { return };
            after = std::ops::Bound::Excluded(request);
            self.storage_write_pending.remove(&request);
            match result {
                Some(Ok(())) => {
                    self.accept_response(ScriptResponseMessage {
                        request, response: ScriptResponse::Continue,
                    });
                }
                Some(Err(error)) => {
                    self.fail(format!("storage mutation failed: {error}"));
                    return;
                }
                None => {}
            }
        }
    }


    pub(crate) fn register_boundary_request(&mut self) -> Result<ScriptRequestId, String> {
        let request = self.allocate_request()?;
        self.story_mut().ok_or("no running story")?
            .bind_boundary_request(request).map_err(|error| error.to_string())?;
        Ok(request)
    }

    pub(crate) fn register_effect_request(&mut self, instance: EffectInstanceId) -> Result<ScriptRequestId, String> {
        let request = self.allocate_request()?;
        self.story_mut().ok_or("no running story")?
            .bind_effect_request(request, instance).map_err(|error| error.to_string())?;
        Ok(request)
    }

    pub(crate) fn overlay_matches(&self, name: &str, component: &str, arguments: &[crate::script::ui::UiPayload]) -> bool {
        self.mounted_ui_overlays.get(name)
            .is_some_and(|overlay| overlay.component == component && overlay.arguments == arguments)
    }

    fn prune_removed_overlays(&mut self) {
        if let SessionState::Running(story) = &self.session {
            self.mounted_ui_overlays.retain(|key, _|
                key == "__role.dialogue" || story.mounted_ui_exists(key));
        }
    }

    pub(crate) fn cancel_pending_requests(&mut self) -> Result<(), String> {
        self.generation = RuntimeGeneration::default();
        self.pending_ui_screen = None;
        self.pending_ui_arguments.clear();
        self.response_inbox.clear();
        self.restore_pending = false;
        self.pending_entry_capture = None;
        self.storage_load_pending = None;
        self.host_checkpoint_load_pending = None;
        self.host_checkpoint_load_failed = false;
        self.storage_write_pending.clear();
        if let Some(story) = self.story_mut() {
            story.cancel_pending_work().map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    pub(crate) fn install_presentation_effects(
        &mut self,
        effects: Vec<super::capabilities::StoryEffect>,
    ) {
        if effects.is_empty() {
            return;
        }
        self.restore_batch_size = self.restore_batch_size.saturating_add(effects.len());
        if let Some(story) = self.story_mut() {
            story.prepend_effects(effects);
        }
    }

    pub(crate) fn apply_restored(&mut self, mut prepared: Self) {
        prepared.next_request_id = self.next_request_id.max(prepared.next_request_id);
        prepared.failure_cleanup_pending |= self.failure_cleanup_pending;
        *self = prepared;
    }

    pub(crate) fn allocate_request(&mut self) -> Result<ScriptRequestId, String> {
        self.next_request_id = self.next_request_id.checked_add(1)
            .ok_or_else(|| "script request identifier space exhausted".to_string())?;
        Ok(ScriptRequestId(self.next_request_id))
    }

    pub(crate) fn accept_response(&mut self, message: ScriptResponseMessage) {
        if self.owns_request(message.request) {
            self.response_inbox.entry(message.request).or_insert(message.response);
        }
    }
}

#[cfg(test)]
mod tests ;
