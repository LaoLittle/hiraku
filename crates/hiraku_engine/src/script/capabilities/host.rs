//! Stateful host execution and non-serialized owned domain context.
use crate::script::animation::{AnimationSpec, Easing};
use crate::script::capabilities::geometry::ActorPlacement;
use crate::script::capabilities::schema::{StoryControlBuiltins, story_host_schema};
use crate::script::capabilities::ui_roles::{UiRoleCodec, UiTarget};
use crate::script::capabilities::{
    ActorIdentity, CHOICE_BUILDER_HANDLE_TYPE, CameraHandle, CameraOperation, CameraScope,
    NativeSubmission, OPTION_BUILDER_HANDLE_TYPE, OperationSubmission, StoryCallOutcome,
    StoryControl, StoryEffect, StoryTaskKind, actor_patch, clock, is_callable, movie, native_api,
    scene_visuals, scoped_api, sound, ui_overlay,
};
use crate::script::navigation::NavigationRequest;
use crate::script::story::{CameraEffectScope, CameraProjectionMode};
use hiraku_script::native::{NativeError, NativeRegistry};
use hiraku_script::{BuiltinCall, BuiltinId, StatementValue, TextTemplate, Value};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, ops::Deref, sync::Arc, time::Duration};
use thiserror::Error;

pub(crate) enum StoryRegistryRef {
    Static(&'static NativeRegistry<StoryHostContext>),
    Custom(Arc<NativeRegistry<StoryHostContext>>),
}

impl Deref for StoryRegistryRef {
    type Target = NativeRegistry<StoryHostContext>;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Static(registry) => registry,
            Self::Custom(registry) => registry,
        }
    }
}

/// Stateful native-function host for the HKS runtime.
///
/// It owns statement-scoped actor builders and exposes effects as plain data so
/// an ECS system can dispatch them without giving native functions world access.
pub(crate) struct StoryNativeHost {
    pub(crate) context: StoryHostContext,
    pub(crate) registry: StoryRegistryRef,
    pub(crate) controls: &'static StoryControlBuiltins,
    pub(crate) custom_modules: crate::script::custom_modules::CustomNativeModules,
}

impl Default for StoryNativeHost {
    fn default() -> Self {
        Self::new()
    }
}

impl StoryNativeHost {
    pub(crate) fn uses_component_origin(&self, builtin: BuiltinId) -> bool {
        builtin == self.controls.open_ui
            || builtin == self.controls.mount_ui
            || builtin == self.controls.set_ui
            || builtin == self.controls.with_role
    }
    pub(crate) fn ensure_origin(&mut self, origin: Option<&str>) {
        if self.context.origin.as_deref() != origin {
            self.context.origin = origin.map(str::to_owned);
        }
    }
    pub(crate) fn ensure_execution(
        &mut self,
        execution: crate::script::execution_runtime::ExecutionId,
    ) {
        self.context.execution = execution;
    }
    pub(crate) fn set_symbols(&mut self, symbols: hiraku_script::symbol::SymbolManifest) {
        self.context.symbols = symbols;
    }

    pub(crate) fn set_program(&mut self, program: hiraku_script::LinkedProgram) {
        self.context.program = Some(program);
    }
    pub(crate) async fn storage_call(
        call: &BuiltinCall,
        symbols: hiraku_script::symbol::SymbolManifest,
    ) -> Result<Value, String> {
        #[cfg(target_arch = "wasm32")]
        crate::storage::ui_queries::warm_native_query(call).await?;
        let mut context = StoryHostContext {
            symbols,
            storage_blocking: true,
            ..Default::default()
        };
        story_host_schema()
            .registry
            .call(&mut context, call)
            .map_err(|error| error.to_string())
    }
    pub(crate) fn actor_motion_revision(&self, display: &str) -> Option<u64> {
        self.context
            .actors
            .presentations
            .values()
            .filter(|actor| actor.display_instance == display)
            .map(|actor| actor.motion_revision)
            .max()
    }

    pub(crate) fn actor_motion_is_current(&self, display: &str, revision: u64) -> bool {
        self.context
            .actors
            .presentations
            .values()
            .any(|actor| actor.display_instance == display && actor.motion_revision == revision)
    }

    pub(crate) fn actor_clip_motion_revision(&self, display: &str) -> Option<u64> {
        self.context
            .actors
            .presentations
            .values()
            .filter(|actor| actor.display_instance == display)
            .map(|actor| actor.clip_motion_revision)
            .max()
    }

    pub(crate) fn actor_clip_motion_is_current(&self, display: &str, revision: u64) -> bool {
        self.context
            .actors
            .presentations
            .values()
            .any(|actor| actor.display_instance == display && actor.clip_motion_revision == revision)
    }

    pub(crate) fn actor_placement_revision(&self, display: &str) -> Option<u64> {
        self.context
            .actors
            .presentations
            .values()
            .filter(|actor| actor.display_instance == display)
            .map(|actor| actor.placement_revision)
            .max()
    }

    pub(crate) fn actor_placement_is_current(&self, display: &str, revision: u64) -> bool {
        self.context
            .actors
            .presentations
            .values()
            .any(|actor| actor.display_instance == display && actor.placement_revision == revision)
    }

    pub(crate) fn set_canvas_size(&mut self, size: [f32; 2]) {
        self.context.set_canvas_size(size);
    }

    pub(crate) fn set_localization(&mut self, localization: crate::localization::Localization) {
        self.context.localization = localization;
    }

    pub(crate) fn canvas_size(&self) -> [f32; 2] {
        self.context.canvas_size()
    }

    pub(crate) fn new() -> Self {
        Self::with_modules(&crate::script::custom_modules::CustomNativeModules::default())
    }

    pub(crate) fn with_modules(
        modules: &crate::script::custom_modules::CustomNativeModules,
    ) -> Self {
        let schema = story_host_schema();
        let mut context = StoryHostContext::default();
        context.role_codec = Some(schema.role_codec);
        let registry = match modules.story_registry() {
            Some(custom) => StoryRegistryRef::Custom(custom),
            None => StoryRegistryRef::Static(&schema.registry),
        };
        Self {
            context,
            registry,
            controls: &schema.controls,
            custom_modules: modules.clone(),
        }
    }

    pub(crate) fn custom_modules(&self) -> &crate::script::custom_modules::CustomNativeModules {
        &self.custom_modules
    }

    pub(crate) fn call(&mut self, call: &BuiltinCall) -> Result<StoryCallOutcome, StoryHostError> {
        if call.builtin == self.controls.with_input {
            return scoped_api::input_scope(call)
                .map(StoryCallOutcome::Control)
                .map_err(|error| StoryHostError::Native(error.to_string()));
        }
        if call.builtin == self.controls.with_click_skip {
            return scoped_api::click_skip_scope(call)
                .map(StoryCallOutcome::Control)
                .map_err(|error| StoryHostError::Native(error.to_string()));
        }
        if call.builtin == self.controls.with_role {
            return scoped_api::role_scope(&self.context, call)
                .map(StoryCallOutcome::Control)
                .map_err(|error| StoryHostError::Native(error.to_string()));
        }
        if call.builtin == self.controls.goto {
            let request = NavigationRequest::from_goto_call(call)
                .map_err(|error| StoryHostError::Native(error.to_string()))?;
            return Ok(StoryCallOutcome::Control(StoryControl::Navigate(request)));
        }
        if call.builtin == self.controls.sequence || call.builtin == self.controls.parallel {
            let closure = call
                .arguments
                .first()
                .map(|argument| argument.value.clone())
                .filter(is_callable)
                .ok_or(StoryHostError::InvalidArguments(
                    "seq/par require a trailing closure",
                ))?;
            let kind = if call.builtin == self.controls.sequence {
                StoryTaskKind::Sequence
            } else {
                StoryTaskKind::Parallel
            };
            return Ok(StoryCallOutcome::Control(StoryControl::SpawnTask {
                kind,
                closure,
            }));
        }
        if call.builtin == self.controls.choice {
            let [body_arg] = call.arguments.as_slice() else {
                return Err(StoryHostError::InvalidArguments(
                    "choice requires a trailing block `{ ... }`; set prompt inside via `prompt(\"...\")`",
                ));
            };
            if !is_callable(&body_arg.value) {
                return Err(StoryHostError::InvalidArguments(
                    "choice requires a trailing closure",
                ));
            }
            return Ok(StoryCallOutcome::Control(StoryControl::BeginChoice {
                closure: body_arg.value.clone(),
            }));
        }
        if call.builtin == self.controls.choice_prompt {
            let Some(Value::Handle {
                type_id: CHOICE_BUILDER_HANDLE_TYPE,
                id: builder,
            }) = &call.receiver
            else {
                return Err(StoryHostError::InvalidArguments(
                    "prompt requires a ChoiceBuilder receiver",
                ));
            };
            let (prompt, prompt_is_template) = call
                .arguments
                .first()
                .and_then(|argument| match &argument.value {
                    Value::String(prompt) => Some((prompt.clone(), false)),
                    Value::TextTemplate(prompt) => Some((prompt.source.clone(), true)),
                    _ => None,
                })
                .ok_or(StoryHostError::InvalidArguments(
                    "prompt requires a string or text template",
                ))?;
            return Ok(StoryCallOutcome::Control(StoryControl::SetChoicePrompt {
                builder: *builder,
                prompt,
                prompt_is_template,
            }));
        }
        if call.builtin == self.controls.option {
            let Some(Value::Handle {
                type_id: CHOICE_BUILDER_HANDLE_TYPE,
                id: builder,
            }) = &call.receiver
            else {
                return Err(StoryHostError::InvalidArguments(
                    "option requires a ChoiceBuilder receiver",
                ));
            };
            let (label, label_is_template) = call
                .arguments
                .first()
                .and_then(|argument| match &argument.value {
                    Value::String(label) => Some((label.clone(), false)),
                    Value::TextTemplate(label) => Some((label.source.clone(), true)),
                    _ => None,
                })
                .ok_or(StoryHostError::InvalidArguments(
                    "option requires a string label",
                ))?;
            return Ok(StoryCallOutcome::Control(StoryControl::BeginChoiceOption {
                builder: *builder,
                label,
                label_is_template,
            }));
        }
        if call.builtin == self.controls.commit_option {
            let [builder_arg, closure_arg] = call.arguments.as_slice() else {
                return Err(StoryHostError::InvalidArguments(
                    "commitChoiceOption requires an OptionBuilder and a closure",
                ));
            };
            let Value::Handle {
                type_id: OPTION_BUILDER_HANDLE_TYPE,
                id,
            } = &builder_arg.value
            else {
                return Err(StoryHostError::InvalidArguments(
                    "commitChoiceOption requires an OptionBuilder",
                ));
            };
            if !is_callable(&closure_arg.value) {
                return Err(StoryHostError::InvalidArguments(
                    "option requires a trailing closure",
                ));
            }
            return Ok(StoryCallOutcome::Control(
                StoryControl::CommitChoiceOption {
                    id: *id,
                    closure: closure_arg.value.clone(),
                },
            ));
        }
        if call.builtin == self.controls.option_parameters {
            let Some(Value::Handle {
                type_id: OPTION_BUILDER_HANDLE_TYPE,
                id,
            }) = &call.receiver
            else {
                return Err(StoryHostError::InvalidArguments(
                    "params requires an OptionBuilder receiver",
                ));
            };
            let argument = call
                .arguments
                .first()
                .ok_or(StoryHostError::InvalidArguments("params requires a value"))?;
            let value = crate::script::hks_value_to_stored(&argument.value)
                .map_err(|error| StoryHostError::Native(error.to_string()))?;
            return Ok(StoryCallOutcome::Control(
                StoryControl::SetChoiceParameters { id: *id, value },
            ));
        }
        if call.builtin == self.controls.enable_option {
            let Some(Value::Handle {
                type_id: OPTION_BUILDER_HANDLE_TYPE,
                id,
            }) = &call.receiver
            else {
                return Err(StoryHostError::InvalidArguments(
                    "enable requires an OptionBuilder receiver",
                ));
            };
            let Some(hiraku_script::runtime::CallArgument {
                value: Value::Bool(enabled),
                ..
            }) = call.arguments.first()
            else {
                return Err(StoryHostError::InvalidArguments("enable requires Bool"));
            };
            return Ok(StoryCallOutcome::Control(
                StoryControl::EnableChoiceOption {
                    id: *id,
                    enabled: *enabled,
                },
            ));
        }
        if call.builtin == self.controls.random_int {
            let [min, max] = call.arguments.as_slice() else {
                return Err(StoryHostError::InvalidArguments(
                    "randomInt requires min and exclusive max",
                ));
            };
            let (min, max) = match (&min.value, &max.value) {
                (Value::Int(min), Value::Int(max))
                    if *min >= i32::MIN as i64 && *min <= i32::MAX as i64
                        && *max >= i32::MIN as i64 && *max <= i32::MAX as i64 => (min, max),
                _ => return Err(StoryHostError::InvalidArguments(
                    "randomInt expects exact integers",
                )),
            };
            if min >= max {
                return Err(StoryHostError::InvalidArguments(
                    "randomInt requires min < max",
                ));
            }
            return Ok(StoryCallOutcome::Control(StoryControl::RandomInt {
                min: *min,
                max: *max,
            }));
        }
        if call.builtin == self.controls.open_ui {
            let [component_arg, props_arg] = call.arguments.as_slice() else {
                return Err(StoryHostError::InvalidArguments(
                    "ui.open requires a component function and props value",
                ));
            };
            if !matches!(component_arg.value, Value::Function { .. }) {
                return Err(StoryHostError::InvalidArguments(
                    "ui.open requires a UI component function reference; use ui.openRole(roles.*, props) for roles",
                ));
            }
            let target = UiTarget::decode_with_program(
                &component_arg.value,
                self.context.role_codec,
                self.context.program.as_ref(),
            )
            .map_err(|error| StoryHostError::Native(error.to_string()))?;
            let origin = self.context.origin.clone();
            return Ok(StoryCallOutcome::Control(StoryControl::OpenUi {
                target,
                origin,
                arguments: vec![props_arg.value.clone()],
            }));
        }
        if call.builtin == self.controls.open_ui_role {
            let [role_arg, props_arg] = call.arguments.as_slice() else {
                return Err(StoryHostError::InvalidArguments(
                    "ui.openRole requires a Role and props value",
                ));
            };
            let role = self
                .context
                .role_codec
                .ok_or(StoryHostError::InvalidArguments("Role codec unavailable"))?
                .decode(&role_arg.value)
                .map_err(|error| StoryHostError::Native(error.to_string()))?;
            return Ok(StoryCallOutcome::Control(StoryControl::OpenUi {
                target: UiTarget::Role(role),
                origin: None,
                arguments: vec![props_arg.value.clone()],
            }));
        }
        if call.builtin == self.controls.await_task {
            let task = call
                .receiver
                .as_ref()
                .or_else(|| call.arguments.first().map(|argument| &argument.value))
                .and_then(|value| match value {
                    Value::Task(task) => Some(*task),
                    _ => None,
                })
                .ok_or(StoryHostError::InvalidArguments(
                    "wait requires a task handle",
                ))?;
            return Ok(StoryCallOutcome::Control(StoryControl::WaitTask { task }));
        }

        let value = self
            .registry
            .call(&mut self.context, call)
            .map_err(|error| match error {
                NativeError::WouldBlock => StoryHostError::WouldBlock,
                error => StoryHostError::Native(error.to_string()),
            })?;
        Ok(match self.context.operation_action.take() {
            Some(action) => StoryCallOutcome::Control(action),
            None => StoryCallOutcome::Return(value),
        })
    }

    pub(crate) fn handle_statement(
        &mut self,
        statement: &StatementValue,
    ) -> Result<(), StoryHostError> {
        self.context.handle_statement(statement)
    }

    pub(crate) fn drain_submissions(&mut self) -> std::vec::IntoIter<NativeSubmission> {
        std::mem::take(&mut self.context.commands).into_iter()
    }

    pub(crate) fn snapshot(&self) -> StoryNativeHostSnapshot {
        StoryNativeHostSnapshot {
            suspend_slot: self.context.suspend_slot.clone(),
            next_operation: self.context.next_operation,
            operation_kinds: self.context.operation_kinds.clone(),
            actor_patches: self.context.actors.patches.clone(),
            ui_overlay: self.context.ui_overlay.clone(),
            next_handle: self.context.actors.next_handle,
            actors: self.context.actors.presentations.clone(),
            handles_by_name: self.context.actors.handles_by_name.clone(),
            last_speaker: self.context.dialogue.speaker.clone(),
            dialogue_buffer: self.context.dialogue.buffer.clone(),
            sound: self.context.sound.clone(),
            movie: self.context.movie.clone(),
            next_camera_handle: self.context.camera.next_handle,
            pending_cameras: self.context.camera.pending.clone(),
            scene_visuals: self.context.scene_visuals.clone(),
            clock: self.context.clock.clone(),
            scopes: self.context.scopes.clone(),
        }
    }

    pub(crate) fn has_native_receiver(&self, builtin: BuiltinId) -> bool {
        self.registry
            .signature(builtin)
            .is_some_and(|signature| signature.receiver.is_some())
    }

    pub(crate) fn native_replay_policy(
        &self,
        builtin: BuiltinId,
    ) -> Option<hiraku_script::NativeReplayPolicy> {
        self.registry.replay_policy(builtin)
    }

    pub(crate) fn native_name(&self, builtin: BuiltinId) -> Option<&str> {
        self.registry.name(builtin)
    }

    pub(crate) fn operation_kind(&self, id: u64) -> Option<u32> {
        recorded_operation_kind(&self.context.operation_kinds, id)
    }

    pub(crate) fn retain_operations(&mut self, live: &std::collections::BTreeSet<u64>) {
        self.context
            .operation_kinds
            .retain(|(id, kind)| *kind == 0 || live.contains(id));
    }

    pub(crate) fn host_operation_roots(&self) -> impl Iterator<Item = u64> + '_ {
        self.context
            .ui_overlay
            .referenced_operations()
            .chain(self.context.movie.referenced_operations())
    }

    pub(crate) fn host_value_roots(&self) -> impl Iterator<Item = &Value> + '_ {
        self.context.ui_overlay.pending_value_roots()
    }

    pub(crate) fn discard_builders(&mut self) {
        self.context.scene_visuals.pending.clear();
        self.context.camera.pending.clear();
        self.context.actors.patches.discard_builders();
        self.context.ui_overlay.discard_builders();
        self.context.sound.discard_builders();
        self.context.movie.discard_builders();
        self.context.clock.discard_builders();
    }

    pub(crate) fn has_pending_commands(&self) -> bool {
        !self.context.commands.is_empty()
    }

    pub(crate) fn has_pending_builders(&self) -> bool {
        !self.context.scene_visuals.pending.is_empty()
            || !self.context.camera.pending.is_empty()
            || self.context.actors.patches.has_pending_builders()
            || self.context.ui_overlay.has_pending_builders()
            || self.context.sound.has_pending_builders()
            || self.context.movie.has_pending_builders()
            || self.context.clock.has_pending_builders()
    }

    pub(crate) fn has_active_scopes(&self) -> bool {
        self.context.scopes.has_active_layers()
    }

    pub(crate) fn reset_presentation(&mut self) {
        self.reset_mounted_ui();
        for actor in self.context.actors.presentations.values_mut() {
            actor.visible = false;
            actor.dirty = false;
        }
        self.context.dialogue.speaker = None;
        self.context.dialogue.buffer = None;
    }

    pub(crate) fn restore(snapshot: StoryNativeHostSnapshot) -> Self {
        Self::restore_with_modules(
            snapshot,
            &crate::script::custom_modules::CustomNativeModules::default(),
        )
    }

    pub(crate) fn restore_with_modules(
        snapshot: StoryNativeHostSnapshot,
        modules: &crate::script::custom_modules::CustomNativeModules,
    ) -> Self {
        let schema = story_host_schema();
        let registry = match modules.story_registry() {
            Some(custom) => StoryRegistryRef::Custom(custom),
            None => StoryRegistryRef::Static(&schema.registry),
        };
        Self {
            context: StoryHostContext {
                canvas_size: None,
                suspend_slot: snapshot.suspend_slot,
                origin: None,
                program: None,
                suppress_screen_effects: false,
                localization: Default::default(),
                symbols: Default::default(),
                storage_blocking: false,
                execution: crate::script::execution_runtime::ExecutionId::MAIN,
                role_codec: Some(schema.role_codec),
                scopes: snapshot.scopes,
                input_initialized: true,
                roles_initialized: true,
                next_operation: snapshot.next_operation,
                operation_kinds: snapshot.operation_kinds,
                operation_action: None,
                ui_overlay: snapshot.ui_overlay,
                actors: ActorHostState {
                    patches: snapshot.actor_patches,
                    next_handle: snapshot.next_handle,
                    presentations: snapshot.actors,
                    handles_by_name: snapshot.handles_by_name,
                },
                camera: CameraHostState {
                    next_handle: snapshot.next_camera_handle,
                    pending: snapshot.pending_cameras,
                },
                dialogue: DialogueHostState {
                    speaker: snapshot.last_speaker,
                    buffer: snapshot.dialogue_buffer,
                    keep_on_advance: false,
                },
                commands: Vec::new(),
                sound: snapshot.sound,
                movie: snapshot.movie,
                scene_visuals: snapshot.scene_visuals,
                clock: snapshot.clock,
            },
            registry,
            controls: &schema.controls,
            custom_modules: modules.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct StoryNativeHostSnapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) suspend_slot: Option<std::sync::Arc<String>>,
    #[serde(default)]
    pub(crate) clock: clock::ClockState,
    pub(crate) next_operation: u64,
    pub(crate) operation_kinds: Vec<(u64, u32)>,
    pub(crate) actor_patches: actor_patch::ActorPatchState,
    pub(crate) ui_overlay: ui_overlay::UiOverlayState,
    pub(crate) scene_visuals: scene_visuals::SceneVisualState,
    pub(crate) next_handle: u64,
    pub(crate) actors: BTreeMap<u64, ActorPresentation>,
    pub(crate) handles_by_name: BTreeMap<String, u64>,
    pub(crate) last_speaker: Option<String>,
    pub(crate) dialogue_buffer: Option<String>,
    pub(crate) sound: sound::SoundState,
    pub(crate) movie: movie::MovieState,
    pub(crate) next_camera_handle: u64,
    pub(crate) pending_cameras: BTreeMap<u64, PendingCamera>,
    pub(in crate::script) scopes: crate::script::scopes::AuthorScopes,
}

impl StoryNativeHostSnapshot {
    pub(crate) fn operation_limit(&self) -> u64 {
        self.next_operation
    }

    pub(crate) fn operation_kind(&self, id: u64) -> Option<u32> {
        recorded_operation_kind(&self.operation_kinds, id)
    }

    pub(crate) fn retain_operations(&mut self, live: &std::collections::BTreeSet<u64>) {
        self.operation_kinds
            .retain(|(id, kind)| *kind == 0 || live.contains(id));
    }

    pub(crate) fn host_operation_roots(&self) -> impl Iterator<Item = u64> + '_ {
        self.ui_overlay
            .referenced_operations()
            .chain(self.movie.referenced_operations())
    }

    pub(crate) fn host_value_roots(&self) -> impl Iterator<Item = &Value> + '_ {
        self.ui_overlay.pending_value_roots()
    }

    pub(crate) fn has_pending_builders(&self) -> bool {
        !self.scene_visuals.pending.is_empty()
            || !self.pending_cameras.is_empty()
            || self.actor_patches.has_pending_builders()
            || self.ui_overlay.has_pending_builders()
            || self.sound.has_pending_builders()
            || self.movie.has_pending_builders()
            || self.clock.has_pending_builders()
    }

    pub(crate) fn has_active_scopes(&self) -> bool {
        self.scopes.has_active_layers()
    }

    pub(crate) fn valid_operation_metadata(&self) -> bool {
        self.operation_kinds
            .iter()
            .all(|(id, kind)| *id != 0 && *id <= self.next_operation && *kind != 0)
            && self
                .operation_kinds
                .windows(2)
                .all(|pair| pair[0].0 < pair[1].0)
            && self
                .ui_overlay
                .valid_ownership(&self.operation_kinds, self.next_operation)
    }
}

pub(crate) fn recorded_operation_kind(kinds: &[(u64, u32)], id: u64) -> Option<u32> {
    let index = kinds.binary_search_by_key(&id, |(id, _)| *id).ok()?;
    let kind = kinds[index].1;
    (kind != 0).then_some(kind)
}

fn is_zero_u64(value: &u64) -> bool {
    *value == 0
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct ActorPresentation {
    pub(crate) rotation: f32,
    pub(crate) display_instance: String,
    pub(crate) placement_animation: Option<AnimationSpec>,
    pub(crate) name: String,
    pub(crate) instance: String,
    pub(crate) motion_revision: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub(crate) clip_motion_revision: u64,
    #[serde(default)]
    pub(crate) placement_revision: u64,
    pub(crate) pending_offset: Option<crate::script::actor_motion::ActorOffset>,
    pub(crate) expressions: Vec<String>,
    pub(crate) position: [f32; 2],
    pub(crate) scale: f32,
    pub(crate) dirty: bool,
    pub(crate) focused: bool,
    pub(crate) dissolve: Option<(String, f32)>,
    pub(crate) visible: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct PendingCamera {
    pub(crate) blur: Option<f32>,
    pub(crate) zoom: Option<f32>,
    pub(crate) zoom_view_space: bool,
    pub(crate) offset: Option<[f32; 3]>,
    pub(crate) anchor: Option<[f32; 2]>,
    pub(crate) rotation: Option<[f32; 3]>,
    pub(crate) projection: Option<CameraProjectionMode>,
    pub(crate) scope: CameraEffectScope,
    pub(crate) duration: Duration,
    pub(crate) ease: Easing,
}

#[derive(Default)]
pub(crate) struct StoryHostContext {
    pub(crate) canvas_size: Option<[f32; 2]>,
    pub(crate) suppress_screen_effects: bool,
    pub(crate) localization: crate::localization::Localization,
    pub(crate) suspend_slot: Option<std::sync::Arc<String>>,
    pub(crate) origin: Option<String>,
    pub(crate) program: Option<hiraku_script::LinkedProgram>,
    pub(crate) clock: clock::ClockState,
    pub(crate) symbols: hiraku_script::symbol::SymbolManifest,
    pub(crate) storage_blocking: bool,
    pub(crate) execution: crate::script::execution_runtime::ExecutionId,
    pub(crate) role_codec: Option<UiRoleCodec>,
    pub(in crate::script) scopes: crate::script::scopes::AuthorScopes,
    pub(crate) input_initialized: bool,
    pub(crate) roles_initialized: bool,
    pub(crate) next_operation: u64,
    pub(crate) operation_kinds: Vec<(u64, u32)>,
    pub(crate) operation_action: Option<StoryControl>,
    pub(crate) ui_overlay: ui_overlay::UiOverlayState,
    pub(crate) scene_visuals: scene_visuals::SceneVisualState,
    pub(crate) commands: Vec<NativeSubmission>,
    pub(crate) sound: sound::SoundState,
    pub(crate) movie: movie::MovieState,
    pub(crate) actors: ActorHostState,
    pub(crate) camera: CameraHostState,
    pub(crate) dialogue: DialogueHostState,
}

impl StoryHostContext {
    pub(crate) fn set_canvas_size(&mut self, size: [f32; 2]) {
        if size.into_iter().all(|v| v.is_finite() && v > 0.0) {
            self.canvas_size = Some(size);
        }
    }

    pub(crate) fn canvas_size(&self) -> [f32; 2] {
        self.canvas_size.unwrap_or(super::geometry::DEFAULT_CANVAS_SIZE)
    }

    pub(crate) fn push_effect(&mut self, effect: StoryEffect) {
        self.commands.push(NativeSubmission::Effect(effect));
    }

    pub(crate) fn submit_operation(
        &mut self,
        effects: impl IntoIterator<Item = StoryEffect>,
        result: Value,
    ) -> Result<u64, NativeError> {
        self.submit_operation_with(|_| effects, result)
    }

    pub(crate) fn submit_operation_with<I: IntoIterator<Item = StoryEffect>>(
        &mut self,
        effects: impl FnOnce(u64) -> I,
        result: Value,
    ) -> Result<u64, NativeError> {
        let id = self
            .next_operation
            .checked_add(1)
            .ok_or_else(|| NativeError::message("operation identities exhausted"))?;
        self.next_operation = id;
        self.operation_kinds.push((id, 0));
        self.commands
            .push(NativeSubmission::Operation(OperationSubmission {
                id,
                effects: effects(id).into_iter().collect(),
                result,
            }));
        Ok(id)
    }

    pub(crate) fn register_operation_kind(
        &mut self,
        id: u64,
        type_id: u32,
    ) -> Result<(), NativeError> {
        let index = self
            .operation_kinds
            .binary_search_by_key(&id, |(id, _)| *id)
            .map_err(|_| NativeError::message("operation does not belong to this session"))?;
        let slot = &mut self.operation_kinds[index].1;
        if type_id == 0 || *slot != 0 {
            return Err(NativeError::message(
                "invalid or already registered operation kind",
            ));
        }
        *slot = type_id;
        Ok(())
    }

    pub(crate) fn validate_operation_kind(&self, id: u64, type_id: u32) -> Result<(), NativeError> {
        let kind = recorded_operation_kind(&self.operation_kinds, id);
        if type_id != 0 && kind == Some(type_id) {
            Ok(())
        } else {
            Err(NativeError::message("invalid operation kind or session"))
        }
    }

    pub(crate) fn await_operation(&mut self, id: u64) -> Result<(), NativeError> {
        self.operation_action = Some(StoryControl::AwaitOperation { operation: id });
        Ok(())
    }

    pub(crate) fn cancel_operation(&mut self, id: u64) -> Result<(), NativeError> {
        self.operation_action = Some(StoryControl::CancelOperation { operation: id });
        Ok(())
    }

    pub(crate) fn handle_statement(
        &mut self,
        statement: &StatementValue,
    ) -> Result<(), StoryHostError> {
        if let StatementValue::String(text) = statement {
            native_api::native_narrate(self, TextTemplate(text.clone().into()))
                .map_err(|error| StoryHostError::Native(error.to_string()))?;
        }
        Ok(())
    }

    pub(crate) fn flush(&mut self, handle: u64) -> Result<(), StoryHostError> {
        let command = {
            let pending = self.actors.actor_mut(handle)?;
            if !pending.dirty || !pending.visible {
                return Ok(());
            }
            pending.dirty = false;
            let display = pending.display_instance.clone();
            let next_placement = self
                .actors
                .presentations
                .values()
                .map(|actor| actor.placement_revision)
                .max()
                .unwrap_or(0)
                .checked_add(1)
                .ok_or(StoryHostError::InvalidArguments(
                    "actor placement revisions exhausted",
                ))?;
            for actor in self
                .actors
                .presentations
                .values_mut()
                .filter(|actor| actor.display_instance == display)
            {
                actor.placement_revision = next_placement;
            }
            let pending = self.actors.actor_mut(handle)?;
            StoryEffect::ShowCharacter {
                rotation: pending.rotation,
                placement_animation: pending.placement_animation.take(),
                actor_id: pending.display_instance.clone(),
                character_name: pending.name.clone(),
                expressions: pending.expressions.clone(),
                position: pending.position,
                scale: pending.scale,
                focused: pending.focused,
                dissolve: pending.dissolve.take(),
            }
        };
        self.push_effect(command);
        Ok(())
    }

    pub(crate) fn commit_actor(&mut self, handle: u64) -> Result<(), StoryHostError> {
        self.flush(handle)?;
        if self.actors.actor_mut(handle)?.pending_offset.is_none() {
            return Ok(());
        }
        let next_revision = self
            .actors
            .presentations
            .values()
            .map(|actor| actor.motion_revision)
            .max()
            .unwrap_or(0);
        let actor = self.actors.actor_mut(handle)?;
        if let Some(mut transition) = actor.pending_offset.take() {
            if !actor.visible {
                // A child sequence can reach its first offset after the
                // root story has hidden the actor. Commit the target and
                // complete normally, without resurrecting the actor.
                transition.animation = AnimationSpec::Linear(0.0, false);
            }
            actor.motion_revision =
                next_revision
                    .checked_add(1)
                    .ok_or(StoryHostError::InvalidArguments(
                        "actor motion revisions exhausted",
                    ))?;
            let effect = StoryEffect::ActorMotion {
                actor_id: actor.display_instance.clone(),
                revision: actor.motion_revision,
                transition,
            };
            self.push_effect(effect);
        }
        Ok(())
    }

    pub(crate) fn push_actor_clip_motion(
        &mut self,
        handle: u64,
        kind: crate::script::actor_motion::ActorClipMotionKind,
        motion: Option<String>,
        duration: Option<Duration>,
        easing: Easing,
    ) -> Result<(), StoryHostError> {
        let next_revision = self
            .actors
            .presentations
            .values()
            .map(|actor| actor.clip_motion_revision)
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .ok_or(StoryHostError::InvalidArguments(
                "actor clip motion revisions exhausted",
            ))?;
        let (display, character_name, visible) = {
            let actor = self.actors.actor_mut(handle)?;
            (
                actor.display_instance.clone(),
                actor.name.clone(),
                actor.visible,
            )
        };
        for actor in self
            .actors
            .presentations
            .values_mut()
            .filter(|actor| actor.display_instance == display)
        {
            actor.clip_motion_revision = next_revision;
        }
        let duration = if visible {
            duration
        } else {
            Some(Duration::ZERO)
        };
        self.push_effect(StoryEffect::ActorClipMotion {
            actor_id: display,
            character_name,
            revision: next_revision,
            motion,
            kind,
            duration,
            easing,
        });
        Ok(())
    }

    pub(crate) fn commit_camera(&mut self, handle: u64) -> Result<CameraOperation, NativeError> {
        let pending = self
            .camera
            .pending
            .remove(&handle)
            .ok_or_else(|| NativeError::message("camera builder already committed"))?;
        let effect = StoryEffect::SetCamera {
            blur: pending.blur,
            zoom: pending.zoom,
            zoom_view_space: pending.zoom_view_space,
            offset: pending.offset,
            anchor: pending.anchor,
            rotation: pending.rotation,
            projection: pending.projection,
            scope: pending.scope,
            duration: pending.duration,
            ease: pending.ease,
        };
        let id = self.submit_operation([effect], Value::Unit)?;
        self.register_operation_kind(id, 160)?;
        Ok(CameraOperation(id))
    }
}

fn pending_actor(name: &str) -> ActorPresentation {
    ActorPresentation {
        rotation: 0.0,
        placement_animation: None,
        name: name.to_string(),
        instance: name.to_string(),
        display_instance: name.to_string(),
        motion_revision: 0,
        clip_motion_revision: 0,
        placement_revision: 0,
        pending_offset: None,
        expressions: Vec::new(),
        position: [0.0, 0.0],
        scale: 1.0,
        dirty: false,
        focused: false,
        dissolve: None,
        visible: false,
    }
}

#[derive(Debug, Error, PartialEq)]
pub(crate) enum StoryHostError {
    #[error("invalid native arguments: {0}")]
    InvalidArguments(&'static str),
    #[error("unknown actor handle {0}")]
    UnknownActor(u64),
    #[error("HKS native error: {0}")]
    Native(String),
    #[error("native storage call is waiting for IO")]
    WouldBlock,
    #[error("replay native divergence: {0}")]
    ReplayDivergence(String),
}

#[derive(Default)]
pub(crate) struct ActorHostState {
    pub(crate) patches: actor_patch::ActorPatchState,
    pub(crate) next_handle: u64,
    pub(crate) presentations: BTreeMap<u64, ActorPresentation>,
    pub(crate) handles_by_name: BTreeMap<String, u64>,
}

#[derive(Default)]
pub(crate) struct CameraHostState {
    pub(crate) next_handle: u64,
    pub(crate) pending: BTreeMap<u64, PendingCamera>,
}

#[derive(Default)]
pub(crate) struct DialogueHostState {
    pub(crate) speaker: Option<String>,
    pub(crate) buffer: Option<String>,
    pub(crate) keep_on_advance: bool,
}

impl ActorHostState {
    pub(crate) fn char(&mut self, name: String) -> Result<ActorIdentity, StoryHostError> {
        self.character_instance(name.clone(), name)
    }

    pub(crate) fn character_instance(
        &mut self,
        name: String,
        instance: String,
    ) -> Result<ActorIdentity, StoryHostError> {
        if instance.is_empty() || instance.contains("::") {
            return Err(StoryHostError::InvalidArguments(
                "actor instance must be nonempty and cannot contain ::",
            ));
        }
        if let Some(handle) = self.handles_by_name.get(&instance).copied() {
            if self.actor_mut(handle)?.name != name {
                return Err(StoryHostError::InvalidArguments(
                    "actor instance is already assigned to another character",
                ));
            }
            return Ok(ActorIdentity(handle));
        }
        self.next_handle =
            self.next_handle
                .checked_add(1)
                .ok_or(StoryHostError::InvalidArguments(
                    "actor identities exhausted",
                ))?;
        let handle = self.next_handle;
        self.handles_by_name.insert(instance.clone(), handle);
        let mut actor = pending_actor(&name);
        actor.instance = instance;
        actor.display_instance = actor.instance.clone();
        self.presentations.insert(handle, actor);
        Ok(ActorIdentity(handle))
    }

    pub(crate) fn emotion(
        &mut self,
        ActorIdentity(handle): ActorIdentity,
        emotion: String,
    ) -> Result<ActorIdentity, StoryHostError> {
        let pending = self.actor_mut(handle)?;
        pending.expressions.retain(|previous| previous != &emotion);
        pending.expressions.push(emotion);
        pending.dirty = true;
        Ok(ActorIdentity(handle))
    }

    pub(crate) fn at(
        &mut self,
        ActorIdentity(handle): ActorIdentity,
        position: ActorPlacement,
        canvas_size: [f32; 2],
    ) -> Result<ActorIdentity, StoryHostError> {
        let position = position.resolve_for(canvas_size);
        if !position.into_iter().all(f32::is_finite) {
            return Err(StoryHostError::InvalidArguments(
                "position must be finite and representable in canvas coordinates",
            ));
        }
        self.actor_mut(handle)?.position = position;
        self.actor_mut(handle)?.dirty = true;
        Ok(ActorIdentity(handle))
    }

    pub(crate) fn scale(
        &mut self,
        ActorIdentity(handle): ActorIdentity,
        scale: f64,
    ) -> Result<ActorIdentity, StoryHostError> {
        let scale = scale as f32;
        if !scale.is_finite() || scale <= 0.0 {
            return Err(StoryHostError::InvalidArguments(
                "scale must be finite, positive and representable",
            ));
        }
        self.actor_mut(handle)?.scale = scale;
        self.actor_mut(handle)?.dirty = true;
        Ok(ActorIdentity(handle))
    }

    pub(crate) fn focus(
        &mut self,
        ActorIdentity(handle): ActorIdentity,
        focused: bool,
    ) -> Result<ActorIdentity, StoryHostError> {
        self.actor_mut(handle)?.focused = focused;
        self.actor_mut(handle)?.dirty = true;
        Ok(ActorIdentity(handle))
    }

    pub(crate) fn invalidate_actor_motions(
        &mut self,
        display: Option<&str>,
    ) -> Result<(), NativeError> {
        let revision = self
            .presentations
            .values()
            .map(|actor| actor.motion_revision)
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .ok_or_else(|| NativeError::message("actor motion revisions exhausted"))?;
        let clip_motion_revision = self
            .presentations
            .values()
            .map(|actor| actor.clip_motion_revision)
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .ok_or_else(|| NativeError::message("actor clip motion revisions exhausted"))?;
        let placement_revision = self
            .presentations
            .values()
            .map(|actor| actor.placement_revision)
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .ok_or_else(|| NativeError::message("actor placement revisions exhausted"))?;
        for actor in self
            .presentations
            .values_mut()
            .filter(|actor| display.is_none_or(|id| actor.display_instance == id))
        {
            actor.motion_revision = revision;
            if actor.clip_motion_revision != 0 {
                actor.clip_motion_revision = clip_motion_revision;
            }
            actor.placement_revision = placement_revision;
            actor.pending_offset = None;
        }
        Ok(())
    }

    pub(crate) fn actor_mut(
        &mut self,
        handle: u64,
    ) -> Result<&mut ActorPresentation, StoryHostError> {
        self.presentations
            .get_mut(&handle)
            .ok_or(StoryHostError::UnknownActor(handle))
    }
}

impl CameraHostState {
    pub(crate) fn begin(&mut self, scope: CameraScope) -> Result<CameraHandle, NativeError> {
        self.next_handle = self
            .next_handle
            .checked_add(1)
            .ok_or_else(|| NativeError::message("camera builders exhausted"))?;
        let handle = self.next_handle;
        self.pending.insert(
            handle,
            PendingCamera {
                blur: None,
                zoom: None,
                zoom_view_space: false,
                offset: None,
                anchor: None,
                rotation: None,
                projection: None,
                scope: match scope {
                    CameraScope::Background => CameraEffectScope::Background,
                    CameraScope::Scene => CameraEffectScope::World,
                    CameraScope::Canvas => CameraEffectScope::Canvas,
                    CameraScope::Ui => CameraEffectScope::Ui,
                },
                duration: Duration::ZERO,
                ease: Easing::Linear,
            },
        );
        Ok(CameraHandle(handle))
    }

    pub(crate) fn pending_mut(&mut self, handle: u64) -> Result<&mut PendingCamera, NativeError> {
        self.pending
            .get_mut(&handle)
            .ok_or_else(|| NativeError::message(format!("unknown camera handle {handle}")))
    }
}
