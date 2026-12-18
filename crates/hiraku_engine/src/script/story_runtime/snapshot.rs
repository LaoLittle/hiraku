//! Durable story checkpoints and retained-session transfer.

use std::collections::{BTreeMap, VecDeque};

use crate::script::capabilities::{StoryEffect, StoryNativeHost};
use crate::script::execution_runtime::ExecutionRuntime;
use crate::script::story::ScriptRequestId;
use crate::script::story_runtime::{
    ChoiceBuildState, NativeIo, StoryRuntime, StoryRuntimeError, StoryRuntimeEvent,
    StoryRuntimeSnapshot,
};

impl StoryRuntime {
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
        self.pending.is_empty() && self.restored_events.is_empty() && !self.has_pending_native_io()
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

    pub(crate) fn restore(
        bytecode: impl Into<crate::script::story::StoryProgram>,
        mut snapshot: StoryRuntimeSnapshot,
    ) -> Result<Self, StoryRuntimeError> {
        if snapshot.host.suspend_slot.as_deref().is_some_and(|slot| crate::storage::sanitize_slot_name(slot).is_err()) {
            return Err(StoryRuntimeError::InvalidSnapshot("invalid suspend slot"));
        }
        let execution = ExecutionRuntime::restore(bytecode, snapshot.execution)?;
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
        if snapshot.host.mounted_ui_operations().any(|id| {
            snapshot
                .operations
                .get(&id)
                .is_none_or(|operation| operation.cancelled)
        }) {
            return Err(StoryRuntimeError::InvalidSnapshot(
                "mounted UI has no valid operation owner",
            ));
        }
        let mut waiters = std::collections::BTreeSet::new();
        for (operation, state) in &snapshot.operations {
            if !snapshot.host.valid_operation_metadata()
                || *operation == 0
                || *operation > snapshot.host.operation_limit()
                || snapshot.host.operation_kind(*operation).is_none()
                || (state.cancelled && !state.effects.is_empty())
                || (state.effects.is_empty() && !state.waiters.is_empty() && !state.cancelled)
                || state.waiters.iter().any(|waiter| {
                    !execution.is_waiting_for_host(*waiter) || !waiters.insert(*waiter)
                })
            {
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
        let mut host = StoryNativeHost::restore(snapshot.host);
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
}
