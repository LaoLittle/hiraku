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
    pub(crate) recovered_presentation: Option<super::replay_restore::Presentation>,
    pub(crate) restore_batch_size: usize,
    /// Preparation runs separately; the live session remains intact until it succeeds.
    pub(crate) restore_pending: bool,
    /// Story loads transfer ownership only after asynchronous preparation succeeds.
    pub(crate) storage_load_pending: Option<(String, ScriptRequestId)>,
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
    pub(crate) response_inbox: BTreeMap<ScriptRequestId, ScriptResponse>,
    next_request_id: u64,
    failure_cleanup_pending: bool,
}

impl ScriptRuntimeState {
    pub(crate) fn generation(&self) -> RuntimeGeneration { self.generation }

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

    /// Only explicit successful replacement (including restore) recovers a failed session.
    pub(crate) fn start_story(&mut self, story: StoryRuntime) {
        self.replace_story(story);
    }

    fn replace_story(&mut self, story: StoryRuntime) {
        self.composition = Default::default();
        self.generation = RuntimeGeneration::default();
        self.restore_pending = false;
        self.storage_load_pending = None;
        self.storage_write_pending.clear();
        self.pending_ui_screen = None;
        self.pending_ui_arguments.clear();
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
        self.storage_write_pending.clear();
        self.recovered_presentation = None;
        self.restore_batch_size = 0;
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
    /// the option index, a typed `ui.open` takes a portable payload.
    pub(crate) fn button_response(&self, request: ScriptRequestId, value: &crate::state::StoredValue)
        -> Result<ScriptResponse, String> {
        if self.story().is_some_and(|story| story.awaits_choice(request)) {
            return Ok(ScriptResponse::Choice(value.clone()));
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
        self.storage_load_pending = None;
        self.storage_write_pending.clear();
        if let Some(story) = self.story_mut() {
            story.cancel_pending_work().map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    pub(crate) fn restore_presentation(&mut self, scene: &mut crate::state::SceneSnapshot) {
        if let Some(presentation) = self.recovered_presentation.take() {
            *scene = crate::state::SceneSnapshot::from(crate::state::SceneSnapshotData {
                input_mode: scene.input_mode.clone(),
                printer_visible: presentation.printer_visible.unwrap_or(scene.printer_visible),
                dialogue: presentation.dialogue,
                reading: scene.reading,
                reading_identity: scene.reading_identity.clone(),
                choice_playback: scene.choice_playback,
                actor_blurs: presentation.actor_blurs,
                actor_tints: presentation.actor_tints,
                actor_color_grades: presentation.actor_color_grades,
                story_loops: presentation.story_loops,
                ..Default::default()
            });
            self.restore_batch_size = presentation.effects.len();
            if let Some(story) = self.story_mut() { story.prepend_effects(presentation.effects); }
        }
        if let Some(story) = self.story()
            && scene.story_loops.iter().any(|(name, sound)| !story.owns_saved_loop(name, sound)) {
            scene.story_loops.retain(|name, sound| story.owns_saved_loop(name, sound));
        }
        self.synchronize_input_mode(&scene.input_mode);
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
