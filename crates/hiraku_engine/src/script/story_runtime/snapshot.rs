//! Durable story checkpoints and retained-session transfer.

use std::collections::{BTreeMap, VecDeque};

use crate::script::capabilities::{StoryEffect, StoryNativeHost, StoryNativeHostSnapshot};
use crate::script::execution_runtime::ExecutionRuntime;
use crate::script::story::ScriptRequestId;
use crate::script::story_runtime::{
    ChoiceBuildState, EffectInstanceId, NativeIo, OperationState, StoryEntryImportError,
    StoryEntrySnapshot, StoryRuntime, StoryRuntimeError, StoryRuntimeEvent, StoryRuntimeSnapshot,
};
use hiraku_script::Value;

fn validate_host_and_operations(
    host: &StoryNativeHostSnapshot,
    operations: &BTreeMap<u64, OperationState>,
) -> Result<(), StoryRuntimeError> {
    if host
        .suspend_slot
        .as_deref()
        .is_some_and(|slot| crate::storage::sanitize_slot_name(slot).is_err())
    {
        return Err(StoryRuntimeError::InvalidSnapshot("invalid suspend slot"));
    }
    if !host.valid_operation_metadata() {
        return Err(StoryRuntimeError::InvalidSnapshot(
            "invalid operation type metadata",
        ));
    }
    if host.mounted_ui_operations().any(|id| {
        operations
            .get(&id)
            .is_none_or(|operation| operation.cancelled)
    }) {
        return Err(StoryRuntimeError::InvalidSnapshot(
            "mounted UI has no valid operation owner",
        ));
    }
    for (operation, state) in operations {
        if *operation == 0
            || *operation > host.operation_limit()
            || host.operation_kind(*operation).is_none()
            || (state.cancelled && !state.effects.is_empty())
            || (state.effects.is_empty() && !state.waiters.is_empty() && !state.cancelled)
        {
            return Err(StoryRuntimeError::InvalidSnapshot("invalid operation state"));
        }
    }
    Ok(())
}

fn is_portable_operation_result(value: &Value) -> bool {
    matches!(
        value,
        Value::Unit
            | Value::Null
            | Value::Bool(_)
            | Value::Int(_)
            | Value::UInt(_)
            | Value::Number(_)
            | Value::Duration(_)
            | Value::String(_)
            | Value::Handle { .. }
            | Value::Task(_)
    )
}

impl StoryEntrySnapshot {
    pub(crate) fn has_empty_heap(&self) -> bool {
        self.objects == hiraku_script::ObjectHeap::default()
    }

    pub(crate) fn strip_heap(&mut self) -> hiraku_script::ObjectHeap {
        std::mem::take(&mut self.objects)
    }

    pub(crate) fn restore_heap(&mut self, objects: hiraku_script::ObjectHeap) {
        self.objects = objects;
    }

    pub(crate) fn admit_resources(&self) -> Result<(), hiraku_script::VmError> {
        let op_roots = self.operations.values().map(|state| &state.result);
        self.objects.validate_roots(
            self.globals
                .object_roots()
                .chain(op_roots.clone())
                .chain(self.host.host_value_roots()),
        )?;
        let mut bytes = self.objects.value_bytes();
        for value in self
            .globals
            .object_roots()
            .chain(op_roots)
            .chain(self.host.host_value_roots())
        {
            bytes = bytes.saturating_add(value.admitted_bytes()?);
        }
        for name in &self.globals.dormant_modules {
            bytes = bytes.saturating_add(name.len());
        }
        let slots = self
            .globals
            .frame
            .values
            .len()
            .saturating_add(self.globals.dormant_modules.len());
        hiraku_script::Vm::admit_frame_usage(0, slots, bytes)
    }

    pub(crate) fn validate_entry_invariants(&self) -> Result<(), StoryEntryImportError> {
        validate_host_and_operations(&self.host, &self.operations)?;
        if self.host.has_pending_builders() {
            return Err(StoryEntryImportError::InvalidBaseline(
                "entry baseline cannot contain pending host builders".into(),
            ));
        }
        if self.host.has_active_scopes() {
            return Err(StoryEntryImportError::InvalidBaseline(
                "entry baseline cannot contain active author scopes".into(),
            ));
        }
        if self
            .operations
            .values()
            .any(|state| !state.effects.is_empty() || !state.waiters.is_empty())
        {
            return Err(StoryEntryImportError::InvalidBaseline(
                "entry baseline cannot contain active operation effects or waiters".into(),
            ));
        }
        if self
            .operations
            .values()
            .any(|state| !is_portable_operation_result(&state.result))
        {
            return Err(StoryEntryImportError::InvalidBaseline(
                "entry baseline operation result is not portable".into(),
            ));
        }
        if self.next_execution == 0
            || self
                .completed_groups
                .iter()
                .any(|id| id.is_main() || id.task_handle() >= self.next_execution)
        {
            return Err(StoryEntryImportError::InvalidBaseline(
                "entry baseline execution counter is inconsistent".into(),
            ));
        }
        Ok(())
    }

    pub(crate) fn validate_mounted_overlays(
        &self,
        overlays: &BTreeMap<String, crate::state::MountedUiOverlay>,
    ) -> Result<(), StoryEntryImportError> {
        use crate::scene::screen_ui::printer_visibility::DIALOGUE_OVERLAY;
        let mut live: std::collections::BTreeSet<u64> =
            self.host.mounted_ui_operations().collect();
        for key in overlays.keys() {
            if key == DIALOGUE_OVERLAY {
                continue;
            }
            let Some(id) = crate::script::capabilities::ui_overlay::mounted_ui_id(key) else {
                return Err(StoryEntryImportError::InvalidBaseline(format!(
                    "saved mounted UI `{key}` has an invalid instance key"
                )));
            };
            if !live.remove(&id) {
                return Err(StoryEntryImportError::InvalidBaseline(format!(
                    "saved mounted UI `{key}` has no live host owner"
                )));
            }
        }
        if let Some(missing) = live.into_iter().next() {
            return Err(StoryEntryImportError::InvalidBaseline(format!(
                "live mounted UI `{}` is missing its runtime overlay descriptor",
                crate::script::capabilities::ui_overlay::mounted_ui_key(missing)
            )));
        }
        Ok(())
    }
}

impl StoryRuntime {
    /// A show can be waiting for its first asset with no saved sprites. The
    /// host records visibility on commit, even after a hide's receipt is gone.
    pub(crate) fn restored_actor_is_hidden(&self, display: &str) -> bool {
        !self.host.context.actors.presentations.values().any(|actor| {
            actor.display_instance == display && actor.visible
        })
    }

    #[cfg(test)]
    pub(crate) fn active_character_shows(&self) -> usize {
        self.active_task_effects.values().flat_map(|effects| effects.values())
            .filter(|effect| matches!(effect, StoryEffect::ShowCharacter { .. }))
            .count()
    }

    pub(crate) fn suspend_slot(&self) -> Option<&str> {
        self.host.context.suspend_slot.as_deref().map(String::as_str)
    }

    /// Scene and VM sections are framed separately. Never spawn a loop that
    /// the loaded VM cannot subsequently wait for, replace or cancel.
    pub(in crate::script) fn owns_saved_loop(&self, name: &str, sound: &crate::scene::story_loops::LoopSnapshot) -> bool {
        self.effect_routes.get(&sound.owner)
            .and_then(|(task, _)| self.active_task_effects.get(task))
            .and_then(|effects| effects.get(&sound.owner))
            .is_some_and(|effect| matches!(effect, StoryEffect::PlaySfxChannel { channel, path, looped: true, .. }
                if channel == name && path == &sound.key))
    }

    /// Queued events and in-flight native IO are transient; a checkpoint taken
    /// now would lose them. Callers retry once the story settles.
    pub(crate) fn at_snapshot_boundary(&self) -> bool {
        self.pending.is_empty()
            && self.restored_events.is_empty()
            && !self.has_pending_native_io()
            && self.deferred_main_event.is_none()
            && !self.active_task_effects.values().any(|effects|
                effects.values().any(|effect| matches!(effect, StoryEffect::Composition(_))))
    }

    pub(crate) fn snapshot(&self) -> Result<StoryRuntimeSnapshot, StoryRuntimeError> {
        if !self.at_snapshot_boundary() {
            return Err(StoryRuntimeError::NotAtSnapshotBoundary);
        }
        let execution = self.execution.snapshot();
        execution.admit_resources()
            .map_err(crate::script::execution_runtime::ExecutionRuntimeError::from)?;
        Ok(StoryRuntimeSnapshot {
            event_count: self.event_count,
            preload_calls: self.preload_calls,
            plans: self.plans.clone(),
            operations: self.operations.clone(),
            effect_operations: self.effect_operations.clone(),
            effect_origins: self.effect_origins.clone(),
            dialogue_voice_cues: self.dialogue_voice_cues.clone(),
            execution,
            host: self.host.snapshot(),
            active_task_effects: self.active_task_effects.clone(),
            next_effect_instance: self.next_effect_instance,
            deferred_task_completions: self.deferred_task_completions.clone(),
            completed_groups: self.completed_groups.clone(),
            task_waiters: self.task_waiters.clone(),
            choices: self.choices.clone(),
            boundary: self.boundary.clone().map(|mut boundary| {
                boundary.request = None;
                boundary
            }),
            navigation: self.navigation.clone(),
            committed_storage_save: None,
        })
    }

    /// The file describes the continuation after this exact write commits.
    /// The live caller remains suspended until durable publication succeeds.
    pub(crate) fn snapshot_after_storage_save(
        &self,
        request: ScriptRequestId,
    ) -> Result<StoryRuntimeSnapshot, StoryRuntimeError> {
        let instance = self
            .task_requests
            .get(&request)
            .ok_or(StoryRuntimeError::NotAtSnapshotBoundary)?;
        let (owner, bound) = self
            .effect_routes
            .get(instance)
            .ok_or(StoryRuntimeError::NotAtSnapshotBoundary)?;
        if *bound != Some(request)
            || !matches!(
                self.active_task_effects
                    .get(owner)
                    .and_then(|effects| effects.get(instance)),
                Some(StoryEffect::SaveSlot(_))
            )
        {
            return Err(StoryRuntimeError::NotAtSnapshotBoundary);
        }
        let mut snapshot = self.snapshot()?;
        snapshot.committed_storage_save = Some(*instance);
        Ok(snapshot)
    }

    #[cfg(test)]
    pub(crate) fn restore(
        bytecode: impl Into<crate::script::story::StoryProgram>,
        snapshot: StoryRuntimeSnapshot,
    ) -> Result<Self, StoryRuntimeError> {
        Self::restore_with_modules(
            bytecode,
            snapshot,
            &crate::script::custom_modules::CustomNativeModules::default(),
        )
    }

    pub(crate) fn restore_with_modules(
        bytecode: impl Into<crate::script::story::StoryProgram>,
        mut snapshot: StoryRuntimeSnapshot,
        modules: &crate::script::custom_modules::CustomNativeModules,
    ) -> Result<Self, StoryRuntimeError> {
        if snapshot.host.suspend_slot.as_deref().is_some_and(|slot| crate::storage::sanitize_slot_name(slot).is_err()) {
            return Err(StoryRuntimeError::InvalidSnapshot("invalid suspend slot"));
        }
        let execution = ExecutionRuntime::restore_with_modules(bytecode, snapshot.execution, modules)?;
        let mut instances = std::collections::BTreeSet::new();
        for (task, effects) in &snapshot.active_task_effects {
            if effects.is_empty()
                || (execution.mode(*task).is_none()
                    && !snapshot.plans.contains_key(task)
                    && !snapshot.deferred_task_completions.contains_key(task)
                    && !effects
                        .keys()
                        .all(|id| snapshot.effect_operations.contains_key(id)))
            {
                return Err(StoryRuntimeError::InvalidSnapshot(
                    "active effect has no task owner",
                ));
            }
            for instance in effects.keys() {
                if instance.0 == 0
                    || instance.0 > snapshot.next_effect_instance
                    || !instances.insert(*instance)
                {
                    return Err(StoryRuntimeError::InvalidSnapshot(
                        "invalid or duplicate effect instance",
                    ));
                }
            }
        }
        for (task, plan) in &snapshot.plans {
            if plan
                .waiting_on
                .is_some_and(|id| !snapshot.operations.contains_key(&id))
                || plan.batches.iter().any(|(_, _, dependency)| {
                    dependency.is_some_and(|id| !snapshot.operations.contains_key(&id))
                })
            {
                return Err(StoryRuntimeError::InvalidSnapshot(
                    "plan dependency has no operation",
                ));
            }
            if plan.pending_spawn.is_some() && !execution.is_waiting_for_host(*task) {
                return Err(StoryRuntimeError::InvalidSnapshot(
                    "pending nested plan spawn has no suspended owner",
                ));
            }
            if let Some(child) = plan.waiting_on_task
                && (!execution.is_waiting_for_host(*task)
                    || (!snapshot.plans.contains_key(&child)
                        && !snapshot.completed_groups.contains(&child)
                        && execution.mode(child).is_none()))
            {
                return Err(StoryRuntimeError::InvalidSnapshot(
                    "plan task dependency is unknown",
                ));
            }
            if plan.child_tasks.iter().any(|child| {
                !snapshot.plans.contains_key(child)
                    && !snapshot.completed_groups.contains(child)
                    && execution.mode(*child).is_none()
            }) {
                return Err(StoryRuntimeError::InvalidSnapshot(
                    "plan child task is unknown",
                ));
            }
            for (events, _, _) in &plan.batches {
                for event in events {
                    if let StoryRuntimeEvent::TaskEffect { instance, .. } = event {
                        if instance.0 == 0
                            || instance.0 > snapshot.next_effect_instance
                            || !instances.insert(*instance)
                        {
                            return Err(StoryRuntimeError::InvalidSnapshot(
                                "invalid queued effect identity",
                            ));
                        }
                    }
                }
            }
        }
        if snapshot
            .effect_origins
            .keys()
            .any(|instance| !instances.contains(instance))
        {
            return Err(StoryRuntimeError::InvalidSnapshot(
                "resource origin has no effect owner",
            ));
        }
        if !snapshot.host.valid_operation_metadata() {
            return Err(StoryRuntimeError::InvalidSnapshot(
                "invalid operation type metadata",
            ));
        }
        validate_host_and_operations(&snapshot.host, &snapshot.operations)?;
        let mut waiters = std::collections::BTreeSet::new();
        for (operation, state) in &snapshot.operations {
            if state.waiters.iter().any(|waiter| {
                !execution.is_waiting_for_host(*waiter) || !waiters.insert(*waiter)
            }) {
                return Err(StoryRuntimeError::InvalidSnapshot(
                    "invalid operation state",
                ));
            }
            for instance in &state.effects {
                if !instances.contains(instance)
                    || snapshot.effect_operations.get(instance) != Some(operation)
                {
                    return Err(StoryRuntimeError::InvalidSnapshot(
                        "operation effect has no dispatch",
                    ));
                }
            }
        }
        for (task, continuations) in &snapshot.task_waiters {
            if continuations.is_empty()
                || snapshot.completed_groups.contains(task)
                || (!snapshot.plans.contains_key(task) && execution.mode(*task).is_none())
                || continuations.iter().any(|waiter| {
                    !execution.is_waiting_for_host(*waiter) || !waiters.insert(*waiter)
                })
            {
                return Err(StoryRuntimeError::InvalidSnapshot(
                    "invalid task await continuation",
                ));
            }
        }
        if snapshot
            .effect_operations
            .iter()
            .any(|(instance, operation)| {
                snapshot
                    .operations
                    .get(operation)
                    .is_none_or(|state| !state.effects.contains(instance))
            })
        {
            return Err(StoryRuntimeError::InvalidSnapshot(
                "invalid operation completion route",
            ));
        }
        for (index, frame) in snapshot.choices.iter().enumerate() {
            if !execution.is_waiting_for_host(frame.caller) {
                return Err(StoryRuntimeError::InvalidSnapshot(
                    "choice frame caller is not suspended",
                ));
            }
            if index + 1 < snapshot.choices.len() {
                let ChoiceBuildState::RunningBranch { task, .. } = frame.state else {
                    return Err(StoryRuntimeError::InvalidSnapshot(
                        "outer choice frame must be running a branch",
                    ));
                };
                if snapshot.choices[index + 1].caller != task {
                    return Err(StoryRuntimeError::InvalidSnapshot(
                        "nested choice caller does not match enclosing branch",
                    ));
                }
            } else {
                match &frame.state {
                    ChoiceBuildState::Collecting { builder_task, .. }
                        if execution.mode(*builder_task).is_none() =>
                    {
                        return Err(StoryRuntimeError::InvalidSnapshot(
                            "choice builder task is missing",
                        ));
                    }
                    ChoiceBuildState::RunningBranch { task, .. }
                        if execution.mode(*task).is_none()
                            && !snapshot.deferred_task_completions.contains_key(task) =>
                    {
                        return Err(StoryRuntimeError::InvalidSnapshot(
                            "choice branch task is missing",
                        ));
                    }
                    _ => {}
                }
            }
        }
        if let Some(instance) = snapshot.committed_storage_save
            && !snapshot
                .active_task_effects
                .values()
                .any(|effects| matches!(effects.get(&instance), Some(StoryEffect::SaveSlot(_))))
        {
            return Err(StoryRuntimeError::InvalidSnapshot(
                "committed storage checkpoint has no save effect",
            ));
        }
        // The ECS preparation command is transient and is not in the checkpoint.
        // A restored pending jump must still offer an explicit retry.
        if let Some(navigation) = &mut snapshot.navigation {
            navigation.failed = !navigation.retry;
        }
        // Voice playback is transient output rather than durable story state.
        // The execution has already consumed the native call and only keeps an
        // active effect so seq/wait can observe its completion. Loading must
        // complete that effect without emitting PlayVoice again.
        // Checkpoints show their saved dialogue fully revealed. Release waits
        // already bound to that page, but keep next-page waits armed in the VM.
        let transient_instances = snapshot
            .active_task_effects
            .values()
            .flat_map(|effects| effects.iter())
            .filter_map(|(instance, effect)| {
                matches!(
                    effect,
                    StoryEffect::PlayVoice { .. }
                        | StoryEffect::PlaySfx { .. }
                        | StoryEffect::PlaySfxChannel { looped: false, .. }
                        | StoryEffect::WaitForReveal { page_started: true, .. }
                )
                .then_some(*instance)
            })
            .collect::<std::collections::BTreeSet<_>>();
        let restored_events = snapshot
            .active_task_effects
            .iter()
            .flat_map(|(task, effects)| {
                effects
                    .iter()
                    .filter(|(instance, effect)| {
                        !matches!(effect, StoryEffect::WaitForReveal { page_started: false, .. })
                            && !transient_instances.contains(instance)
                            && Some(**instance) != snapshot.committed_storage_save
                    })
                    .map(|(instance, effect)| {
                        (
                            *instance,
                            StoryRuntimeEvent::TaskEffect {
                                task: *task,
                                instance: *instance,
                                effect: effect.clone(),
                            },
                        )
                    })
            })
            .collect::<BTreeMap<_, _>>()
            .into_values()
            .collect();
        let effect_routes = snapshot
            .active_task_effects
            .iter()
            .flat_map(|(task, effects)| effects.keys().map(|instance| (*instance, (*task, None))))
            .collect();
        let mut host = StoryNativeHost::restore_with_modules(snapshot.host, modules);
        host.set_symbols(execution.canonical_symbols().clone());
        host.set_program(execution.linked_program().clone());
        host.validate_scopes(execution.scope_tokens())
            .map_err(StoryRuntimeError::InvalidSnapshot)?;
        let prunable_entries = snapshot
            .operations
            .len()
            .saturating_add(snapshot.completed_groups.len());
        let mut runtime = Self {
            event_count: snapshot.event_count,
            native_trace: Vec::new(),
            native_replay: None,
            native_io: NativeIo::default(),
            unrecordable_input: false,
            preload_calls: snapshot.preload_calls,
            plans: snapshot.plans,
            operations: snapshot.operations,
            effect_operations: snapshot.effect_operations,
            effect_origins: snapshot.effect_origins,
            dialogue_voice_cues: snapshot.dialogue_voice_cues,
            execution,
            host,
            pending: VecDeque::new(),
            effect_provenance: BTreeMap::new(),
            last_event_provenance: None,
            paused_line_barrier: None,
            paused_barrier_reached: false,
            deferred_main_event: None,
            restored_events,
            active_task_effects: snapshot.active_task_effects,
            next_effect_instance: snapshot.next_effect_instance,
            effect_routes,
            task_requests: BTreeMap::new(),
            deferred_task_completions: snapshot.deferred_task_completions,
            completed_groups: snapshot.completed_groups,
            task_waiters: snapshot.task_waiters,
            choices: snapshot.choices,
            boundary: snapshot.boundary.map(|mut boundary| {
                boundary.request = None;
                boundary
            }),
            prepared_ui_reply: None,
            navigation: snapshot.navigation,
            instruction_allowance: 0,
            prunable_entries,
        };
        for instance in transient_instances
            .into_iter()
            .chain(snapshot.committed_storage_save)
        {
            runtime.complete_task_effect(instance)?;
        }
        Ok(runtime)
    }

    /// Native handles and their retained state belong to the story session,
    /// not to an individual called file. VM wait state is deliberately not copied.
    /// Move the retained session into a prepared goto destination only after
    /// preparation succeeds. Old-frame continuations are deliberately cancelled.
    pub(crate) fn adopt_session(
        &mut self,
        previous: &mut Self,
        reset_presentation: bool,
    ) -> Vec<(ScriptRequestId, StoryEffect)> {
        let mut cancellations = Vec::new();
        for effects in std::mem::take(&mut previous.active_task_effects).into_values() {
            for (instance, effect) in effects {
                previous.host.finish_ui_effect(&effect, true);
                if let Some((_, Some(request))) = previous.effect_routes.get(&instance) {
                    cancellations.push((*request, effect));
                }
            }
        }
        for state in previous.operations.values_mut() {
            if !state.effects.is_empty() {
                state.cancelled = true;
            }
            state.effects.clear();
            state.waiters.clear();
        }
        std::mem::swap(&mut self.operations, &mut previous.operations);
        self.completed_groups.append(&mut previous.completed_groups);
        self.completed_groups.extend(previous.plans.keys().copied());
        self.next_effect_instance = self.next_effect_instance.max(previous.next_effect_instance);
        self.execution
            .inherit_execution_counter(&previous.execution);
        std::mem::swap(&mut self.host, &mut previous.host);
        self.host.set_symbols(self.execution.canonical_symbols().clone());
        self.host.set_program(self.execution.linked_program().clone());
        self.host.discard_builders();
        self.host.cancel_scopes(None);
        if reset_presentation {
            self.host.reset_presentation();
        }
        self.prune_completed_state();
        cancellations
    }

    /// Exports an immutable, continuation-free session snapshot at script entry
    /// (after startup or terminal navigation commits, before executing the first
    /// instruction of the destination script).
    pub(crate) fn export_entry_snapshot(&mut self) -> Result<StoryEntrySnapshot, StoryRuntimeError> {
        if !self.at_snapshot_boundary() {
            return Err(StoryRuntimeError::NotAtSnapshotBoundary);
        }
        if !self.plans.is_empty()
            || !self.active_task_effects.is_empty()
            || !self.effect_operations.is_empty()
            || !self.effect_origins.is_empty()
            || !self.effect_routes.is_empty()
            || !self.task_requests.is_empty()
            || !self.deferred_task_completions.is_empty()
            || !self.task_waiters.is_empty()
            || !self.choices.is_empty()
            || self.boundary.is_some()
            || self.navigation.is_some()
            || !self.dialogue_voice_cues.is_empty()
            || !self.execution.is_at_entry()
        {
            return Err(StoryRuntimeError::InvalidSnapshot(
                "story runtime is not at a clean script entry boundary",
            ));
        }
        if self.host.has_pending_commands()
            || self.host.has_pending_builders()
            || self.host.has_active_scopes()
        {
            return Err(StoryRuntimeError::InvalidSnapshot(
                "story host has pending commands, builders, or active scopes at entry",
            ));
        }
        if self
            .operations
            .values()
            .any(|state| !state.effects.is_empty() || !state.waiters.is_empty())
        {
            return Err(StoryRuntimeError::InvalidSnapshot(
                "story runtime has active operation effects or waiters at entry",
            ));
        }
        self.prune_completed_state();
        let op_roots: Vec<&Value> = self
            .operations
            .values()
            .map(|state| &state.result)
            .chain(self.host.host_value_roots())
            .collect();
        let (globals, objects) = self.execution.export_entry_globals(op_roots)?;
        let snapshot = StoryEntrySnapshot {
            globals,
            objects,
            host: self.host.snapshot(),
            operations: self.operations.clone(),
            completed_groups: self.completed_groups.clone(),
            next_execution: self.execution.next_execution_handle(),
            next_effect_instance: EffectInstanceId(self.next_effect_instance),
            preload_calls: self.preload_calls,
            event_count: self.event_count,
        };
        snapshot
            .admit_resources()
            .map_err(crate::script::execution_runtime::ExecutionRuntimeError::from)?;
        Ok(snapshot)
    }

    /// Reconstructs a fresh entry-time `StoryRuntime` for `program` from a saved
    /// `StoryEntrySnapshot`, safely migrating compatible globals and heap aliases
    /// across modified script builds while rebinding the current program and canvas.
    #[allow(dead_code)] // Consumed by Wave 3 local replay recovery and unit tests.
    pub(crate) fn from_entry_snapshot(
        program: crate::script::story::StoryProgram,
        entry: &StoryEntrySnapshot,
        canvas_size: [f32; 2],
    ) -> Result<Self, StoryEntryImportError> {
        entry
            .admit_resources()
            .map_err(crate::script::execution_runtime::ExecutionRuntimeError::from)
            .map_err(StoryRuntimeError::from)?;
        entry.validate_entry_invariants()?;
        let execution = ExecutionRuntime::from_entry_snapshot(
            program,
            &entry.globals,
            &entry.objects,
            entry.next_execution,
        )?;
        let mut host = StoryNativeHost::restore(entry.host.clone());
        host.set_symbols(execution.canonical_symbols().clone());
        host.set_program(execution.linked_program().clone());
        host.set_canvas_size(canvas_size);
        host.validate_scopes(std::iter::empty())
            .map_err(StoryRuntimeError::InvalidSnapshot)?;
        let prunable_entries = entry
            .operations
            .len()
            .saturating_add(entry.completed_groups.len());
        Ok(Self {
            event_count: entry.event_count,
            native_trace: Vec::new(),
            native_replay: None,
            native_io: NativeIo::default(),
            unrecordable_input: false,
            preload_calls: entry.preload_calls,
            plans: BTreeMap::new(),
            operations: entry.operations.clone(),
            effect_operations: BTreeMap::new(),
            effect_origins: BTreeMap::new(),
            dialogue_voice_cues: BTreeMap::new(),
            execution,
            host,
            restored_events: VecDeque::new(),
            pending: VecDeque::new(),
            effect_provenance: BTreeMap::new(),
            last_event_provenance: None,
            paused_line_barrier: None,
            paused_barrier_reached: false,
            deferred_main_event: None,
            active_task_effects: BTreeMap::new(),
            next_effect_instance: entry.next_effect_instance.0,
            effect_routes: BTreeMap::new(),
            task_requests: BTreeMap::new(),
            deferred_task_completions: BTreeMap::new(),
            completed_groups: entry.completed_groups.clone(),
            task_waiters: BTreeMap::new(),
            choices: Vec::new(),
            boundary: None,
            prepared_ui_reply: None,
            navigation: None,
            instruction_allowance: 0,
            prunable_entries,
        })
    }
}
