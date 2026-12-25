//! Shared-budget VM and plan scheduling for the story policy.

use hiraku_script::Value;

use crate::script::capabilities::{
    CHOICE_BUILDER_HANDLE_TYPE, StoryCallOutcome, StoryControl, StoryEffect, StoryHostError,
    StoryTaskKind,
};
use crate::script::execution_runtime::{ExecutionEvent, ExecutionId, ExecutionMode};
use crate::script::story_runtime::{
    ChoiceBuildState, ChoiceFrame, PRUNE_THRESHOLD, PendingPlanSpawn, PlanMode, SessionPlan,
    StoryRuntime, StoryRuntimeError, StoryRuntimeEvent,
};

impl StoryRuntime {
    pub(super) fn plan_mode_for(kind: StoryTaskKind) -> PlanMode {
        match kind {
            StoryTaskKind::Sequence => PlanMode::Sequence,
            StoryTaskKind::Parallel => PlanMode::Parallel,
        }
    }

    pub(super) fn build_plan(
        &mut self,
        caller: ExecutionId,
        mode: PlanMode,
        closure: &Value,
    ) -> Result<ExecutionId, StoryRuntimeError> {
        let task = self.execution.spawn(closure, ExecutionMode::Interactive)?;
        let click_group = self
            .host
            .context
            .scopes
            .click_scope(caller)
            .or_else(|| self.host.context.scopes.click_scope(ExecutionId::MAIN))
            .map(|(token, _)| token);
        let mut plan = SessionPlan::new(mode, click_group);
        let result = self.continue_plan_build(task, &mut plan);
        if let Err(error) = result {
            self.cancel_execution(task);
            return Err(error);
        }
        self.plans.insert(task, plan);
        self.advance_plan(task)?;
        Ok(task)
    }

    fn continue_plan_build(
        &mut self,
        task: ExecutionId,
        plan: &mut SessionPlan,
    ) -> Result<(), StoryRuntimeError> {
        loop {
            let Some(event) = self
                .execution
                .step_execution(task, &mut self.instruction_allowance)?
            else {
                return Ok(());
            };
            match event {
                ExecutionEvent::Call { execution, call } => {
                    let outcome = self.call_native(execution, &call)?;
                    let events = self.drain_submissions(task, Some(plan))?;
                    plan.record(events, false, &self.host);
                    match outcome {
                        StoryCallOutcome::Control(StoryControl::ScopeEntered) => {}
                        StoryCallOutcome::PendingStorage => return Ok(()),
                        StoryCallOutcome::Return(value) => self.execution.resume(task, value)?,
                        StoryCallOutcome::Control(StoryControl::AwaitOperation { operation }) => {
                            let state = self
                                .operations
                                .get(&operation)
                                .ok_or(StoryRuntimeError::UnknownOperation(operation))?;
                            if state.cancelled && state.result != Value::Unit {
                                return Err(StoryRuntimeError::OperationCancelled(operation));
                            }
                            let pending = !state.effects.is_empty();
                            let value = state.result.clone();
                            if pending {
                                plan.record_await(operation);
                            }
                            if pending {
                                self.await_operation(task, operation)?;
                                return Ok(());
                            }
                            self.execution.resume(task, value)?;
                        }
                        StoryCallOutcome::Control(StoryControl::WaitTask { task: dependency }) => {
                            let dependency = ExecutionId::from_task_handle(dependency);
                            let pending = !self.completed_groups.contains(&dependency);
                            self.await_task(task, dependency)?;
                            if pending {
                                return Ok(());
                            }
                        }
                        StoryCallOutcome::Control(StoryControl::CancelOperation { operation }) => {
                            for (events, _, _) in &mut plan.batches {
                                events.retain(|event| {
                                    !matches!(event,
                                    StoryRuntimeEvent::TaskEffect { instance, .. }
                                        if self.effect_operations.get(instance) == Some(&operation))
                                });
                            }
                            self.cancel_operation(operation)?;
                            self.execution.resume(task, Value::Unit)?;
                        }
                        StoryCallOutcome::Control(StoryControl::SpawnTask { kind, closure }) => {
                            let mode = Self::plan_mode_for(kind);
                            if plan.mode == PlanMode::Sequence
                                && (!plan.batches.is_empty()
                                    || self.active_task_effects.contains_key(&task))
                            {
                                plan.pending_spawn = Some(PendingPlanSpawn { mode, closure });
                                return Ok(());
                            }
                            let child = self.build_plan(task, mode, &closure)?;
                            plan.child_tasks.push(child);
                            if plan.mode == PlanMode::Sequence
                                && !self.completed_groups.contains(&child)
                            {
                                plan.waiting_on_task = Some(child);
                                return Ok(());
                            }
                            self.execution
                                .resume(task, Value::Task(child.task_handle()))?;
                            if self.has_pending_native_io() {
                                return Ok(());
                            }
                        }
                        StoryCallOutcome::Control(StoryControl::Navigate(request)) => {
                            plan.record(
                                vec![StoryRuntimeEvent::Effect(StoryEffect::Navigate(request))],
                                true,
                                &self.host,
                            );
                            self.cancel_execution(task);
                            break;
                        }
                        StoryCallOutcome::Control(control) => {
                            return Err(StoryRuntimeError::UnsupportedTaskControl(control));
                        }
                    }
                }
                ExecutionEvent::Statement { value, .. } => {
                    self.host.handle_statement(&value)?;
                    let events = self.drain_submissions(task, Some(plan))?;
                    plan.record(events, false, &self.host);
                }
                ExecutionEvent::ScopeExited {
                    execution,
                    scope,
                    value,
                } => {
                    let events =
                        self.finish_scoped_call(execution, scope, value, Some(plan))?;
                    plan.record(events, false, &self.host);
                }
                ExecutionEvent::Completed { .. } => {
                    self.dialogue_voice_cues.remove(&task);
                    break;
                }
            }
        }
        Ok(())
    }

    fn advance_plan(&mut self, task: ExecutionId) -> Result<(), StoryRuntimeError> {
        if self.has_pending_native_io() {
            return Ok(());
        }
        loop {
            if self.plans.get(&task).is_some_and(|plan| self.plan_is_stale(plan)) {
                self.cancel_sequence_plan(task)?;
                return Ok(());
            }
            if let Some(waiting_task) = self.plans.get(&task).and_then(|plan| plan.waiting_on_task) {
                if !self.completed_groups.contains(&waiting_task) {
                    return Ok(());
                }
                if let Some(plan) = self.plans.get_mut(&task) {
                    plan.waiting_on_task = None;
                }
                self.execution
                    .resume(task, Value::Task(waiting_task.task_handle()))?;
            }
            if self.execution.mode(task).is_some() && !self.execution.is_waiting_for_host(task) {
                if self.instruction_allowance == 0 {
                    return Ok(());
                }
                let mut plan = self.plans.remove(&task).expect("known plan");
                let result = self.continue_plan_build(task, &mut plan);
                self.plans.insert(task, plan);
                result?;
                if self.has_pending_native_io() {
                    return Ok(());
                }
                // A cooperative yield is not an explicit await barrier. Keep
                // the partial batch buffered until construction can continue.
                if self.execution.mode(task).is_some() && !self.execution.is_waiting_for_host(task)
                {
                    return Ok(());
                }
            }
            if self
                .plans
                .get(&task)
                .and_then(|plan| plan.waiting_on)
                .and_then(|operation| self.operations.get(&operation))
                .is_some_and(|state| !state.effects.is_empty())
            {
                return Ok(());
            }
            let batch = self.plans.get_mut(&task).and_then(SessionPlan::next);
            let Some(batch) = batch else {
                if let Some(spawn) = self
                    .plans
                    .get_mut(&task)
                    .and_then(|plan| plan.pending_spawn.take())
                {
                    let child = self.build_plan(task, spawn.mode, &spawn.closure)?;
                    if let Some(plan) = self.plans.get_mut(&task) {
                        plan.child_tasks.push(child);
                        if plan.mode == PlanMode::Sequence && !self.completed_groups.contains(&child)
                        {
                            plan.waiting_on_task = Some(child);
                            return Ok(());
                        }
                    }
                    self.execution
                        .resume(task, Value::Task(child.task_handle()))?;
                    if self.has_pending_native_io() {
                        return Ok(());
                    }
                    continue;
                }
                if self.execution.mode(task).is_some() {
                    return Ok(());
                }
                if self.plans.get(&task).is_some_and(|plan| {
                    plan.child_tasks
                        .iter()
                        .any(|child| !self.completed_groups.contains(child))
                }) {
                    return Ok(());
                }
                self.plans.remove(&task);
                self.complete_group(task, Value::Unit)?;
                return Ok(());
            };
            for event in batch {
                if let StoryRuntimeEvent::TaskEffect { instance, .. } = &event {
                    if !self
                        .effect_operations
                        .get(instance)
                        .is_some_and(|operation| {
                            self.operations
                                .get(operation)
                                .is_some_and(|state| state.cancelled)
                        })
                    {
                        self.dispatch_prepared(task, event);
                    }
                } else {
                    let navigation =
                        matches!(&event, StoryRuntimeEvent::Effect(StoryEffect::Navigate(_)));
                    self.dispatch_prepared(task, event);
                    if navigation {
                        return Ok(());
                    }
                }
            }
            if self.active_task_effects.contains_key(&task) {
                return Ok(());
            }
            if self
                .plans
                .get(&task)
                .and_then(|plan| plan.waiting_on)
                .and_then(|operation| self.operations.get(&operation))
                .is_some_and(|state| !state.effects.is_empty())
            {
                return Ok(());
            }
        }
    }

    fn deadline_signature(&self, id: u64) -> Option<String> {
        let request = self.host.deadline_navigation(id)?;
        let encoded = hiraku_script::hson::to_vec(request).ok()?;
        Some(format!(
            "clock-expiry:{}:{id}:{}",
            self.event_count,
            blake3::hash(&encoded).to_hex()
        ))
    }

    pub(crate) fn replay_deadline_due(&self) -> bool {
        self.native_replay
            .as_ref()
            .and_then(|inputs| inputs.front())
            .filter(|(signature, _)| signature.signature.starts_with("clock-expiry:"))
            .is_some_and(|(signature, _)| {
                let mut parts = signature.signature.split(':');
                parts.next();
                parts.next().and_then(|v| v.parse::<u64>().ok()) == Some(self.event_count)
                    && parts
                        .next()
                        .and_then(|v| v.parse::<u64>().ok())
                        .is_some_and(|id| self.host.deadline_navigation(id).is_some())
            })
    }

    fn expired_navigation(
        &mut self,
    ) -> Result<Option<crate::script::navigation::NavigationRequest>, StoryRuntimeError> {
        let invalid = || {
            StoryRuntimeError::ReplayDivergence(
                "recorded deadline does not match this story execution".into(),
            )
        };
        let id = if let Some(inputs) = &self.native_replay {
            let Some((signature, value)) = inputs
                .front()
                .filter(|(s, _)| s.signature.starts_with("clock-expiry:"))
            else {
                return Ok(None);
            };
            let mut parts = signature.signature.split(':');
            parts.next();
            let count = parts
                .next()
                .and_then(|v| v.parse::<u64>().ok())
                .ok_or_else(invalid)?;
            let id = parts
                .next()
                .and_then(|v| v.parse::<u64>().ok())
                .ok_or_else(invalid)?;
            if count < self.event_count {
                return Err(invalid());
            }
            if count > self.event_count || self.host.deadline_navigation(id).is_none() {
                return Ok(None);
            }
            if self.deadline_signature(id).as_ref() != Some(&signature.signature)
                || signature.script
                    != self
                        .execution
                        .current_script()
                        .or_else(|| self.execution.entry_path())
                        .unwrap_or_default()
                || value != &crate::state::StoredValue::Bool(true)
            {
                return Err(invalid());
            }
            id
        } else {
            let Some(id) = self.host.due_navigation() else {
                return Ok(None);
            };
            id
        };
        let signature = crate::script::replay::ReplayPoint {
            script: self
                .execution
                .current_script()
                .or_else(|| self.execution.entry_path())
                .unwrap_or_default()
                .to_owned(),
            signature: self.deadline_signature(id).ok_or_else(invalid)?,
        };
        let request = self.host.expire_navigation(id).ok_or_else(invalid)?;
        if let Some(inputs) = &mut self.native_replay {
            inputs.pop_front();
        }
        self.native_trace
            .push((signature, crate::state::StoredValue::Bool(true)));
        Ok(Some(request))
    }

    pub(crate) fn event_count(&self) -> u64 {
        self.event_count
    }

    /// When parked at `paused_barrier_reached`, advances the paused line barrier to the next
    /// pending statement's source line so an explicit host `StepFrame` executes one more line
    /// and re-parks cleanly instead of staying permanently blocked at the previous line barrier.
    pub(crate) fn advance_paused_line_barrier(&mut self) -> Option<(String, usize)> {
        if !self.paused_barrier_reached {
            return None;
        }
        let (ref script, cur_line) = self.paused_line_barrier.clone()?;
        if self.deferred_main_event.is_none() && !self.has_executions() {
            return None;
        }
        let next_line = self
            .execution
            .current_source_line_for_execution(ExecutionId::MAIN)
            .filter(|&line| line > cur_line)
            .unwrap_or_else(|| cur_line.saturating_add(1));
        self.paused_line_barrier = Some((script.clone(), next_line));
        self.paused_barrier_reached = false;
        Some((script.clone(), next_line))
    }

    pub(crate) fn step(&mut self) -> Result<Option<StoryRuntimeEvent>, StoryRuntimeError> {
        self.step_with_budget(&mut 10_000)
    }

    pub(crate) fn step_with_budget(
        &mut self,
        remaining: &mut u32,
    ) -> Result<Option<StoryRuntimeEvent>, StoryRuntimeError> {
        self.instruction_allowance = *remaining;
        let result = self.step_bounded();
        *remaining = self.instruction_allowance;
        self.instruction_allowance = 0;
        result
    }

    fn step_bounded(&mut self) -> Result<Option<StoryRuntimeEvent>, StoryRuntimeError> {
        self.last_event_provenance = None;
        if self.paused_barrier_reached {
            return Ok(None);
        }
        self.poll_native_io()?;
        if self.has_pending_native_io() {
            return Ok(None);
        }
        if let Some(navigation) = &mut self.navigation {
            return Ok(std::mem::take(&mut navigation.retry).then(|| {
                StoryRuntimeEvent::Effect(StoryEffect::Navigate(navigation.request.clone()))
            }));
        }
        if let Some(request) = self.expired_navigation()? {
            let event = StoryRuntimeEvent::Effect(StoryEffect::Navigate(request));
            self.suspend_navigation(&event);
            return Ok(Some(event));
        }
        if let Some(event) = self.restored_events.pop_front() {
            self.mark_host_boundary(&event, ExecutionId::MAIN)?;
            self.suspend_navigation(&event);
            return Ok(Some(event));
        }
        let event = self.step_inner()?;
        if let Some(event) = &event {
            self.mark_host_boundary(event, ExecutionId::MAIN)?;
        }
        if let Some(event) = &event {
            self.suspend_navigation(event);
        }
        if let Some(event) = &event {
            self.event_count = self.event_count.checked_add(1).ok_or_else(|| {
                StoryRuntimeError::Capability(StoryHostError::Native(
                    "story event counter exhausted".into(),
                ))
            })?;
            if self.prunable_entries > 0
                && matches!(
                    event,
                    StoryRuntimeEvent::Wait(_)
                        | StoryRuntimeEvent::Choice { .. }
                        | StoryRuntimeEvent::OpenUi { .. }
                        | StoryRuntimeEvent::TaskEffect {
                            effect: StoryEffect::SaveSlot(_),
                            ..
                        }
                )
            {
                self.prune_completed_state();
            }
        }
        self.maybe_prune_completed_state();
        Ok(event)
    }

    fn step_inner(&mut self) -> Result<Option<StoryRuntimeEvent>, StoryRuntimeError> {
        // Choice branches can outlive their builder VM. They and deferred
        // completions are explicit host roots, not incidental register liveness.
        if self.execution.object_collection_due() {
            if self.prunable_entries > 0 {
                self.prune_completed_state();
            }
            let mut roots = self.deferred_task_completions.values().collect::<Vec<_>>();
            roots.extend(self.operations.values().map(|state| &state.result));
            for frame in &self.choices {
                if let ChoiceBuildState::Collecting { options, .. }
                | ChoiceBuildState::AwaitingSelection { options, .. } = &frame.state
                {
                    roots.extend(options.iter().map(|option| &option.body));
                }
            }
            for plan in self.plans.values() {
                if let Some(spawn) = &plan.pending_spawn {
                    roots.push(&spawn.closure);
                }
            }
            for (_, event, _) in &self.pending {
                if let StoryRuntimeEvent::Completed(value) = event {
                    roots.push(value);
                }
            }
            self.execution.collect_objects_if_due(&roots)?;
        }
        if let Some(event) = self.pop_pending()? {
            return Ok(Some(event));
        }
        if let Some((operation, _)) = self.operations.iter().find(|(_, state)| {
            state.cancelled && state.result != Value::Unit && !state.waiters.is_empty()
        }) {
            return Err(StoryRuntimeError::OperationCancelled(*operation));
        }
        loop {
            let completed_before = self.completed_groups.len();
            let mut cursor = std::ops::Bound::Unbounded;
            loop {
                let task = self
                    .plans
                    .range((cursor, std::ops::Bound::Unbounded))
                    .find(|(task, _)| !self.active_task_effects.contains_key(*task))
                    .map(|(task, _)| *task);
                let Some(task) = task else { break };
                cursor = std::ops::Bound::Excluded(task);
                self.advance_plan(task)?;
                if self.has_pending_native_io() {
                    return Ok(None);
                }
            }
            if self.completed_groups.len() == completed_before {
                break;
            }
        }
        if let Some(event) = self.pop_pending()? {
            return Ok(Some(event));
        }
        if self.boundary.is_some() {
            loop {
                if self.has_pending_native_io() {
                    return Ok(None);
                }
                let Some(event) = self
                    .execution
                    .step_children_with_budget(&mut self.instruction_allowance)?
                else {
                    return Ok(None);
                };
                if let Some(event) = self.handle_task_event(event)? {
                    return Ok(Some(event));
                }
                if let Some(event) = self.pop_pending()? {
                    return Ok(Some(event));
                }
                if self.prunable_entries >= PRUNE_THRESHOLD {
                    self.prune_completed_state();
                }
            }
        }
        loop {
            if self.has_pending_native_io() {
                return Ok(None);
            }
            let event = if let Some(deferred) = self.deferred_main_event.take() {
                Some(deferred)
            } else {
                self.execution
                    .step_with_budget(&mut self.instruction_allowance)?
            };
            let Some(event) = event else {
                return Ok(None);
            };
            if let Some((ref target_script, target_line)) = self.paused_line_barrier
                && event.execution().is_main()
                && self.execution.user_story_frame_depth(ExecutionId::MAIN) <= 1
                && self.choices.is_empty()
                && self.execution.current_script() == Some(target_script.as_str())
            {
                match &event {
                    ExecutionEvent::Call { .. } | ExecutionEvent::Statement { .. } => {
                        if self
                            .execution
                            .current_source_line_for_execution(ExecutionId::MAIN)
                            .is_some_and(|line| line > target_line)
                        {
                            self.deferred_main_event = Some(event);
                            self.paused_barrier_reached = true;
                            return Ok(None);
                        }
                    }
                    ExecutionEvent::Completed { .. } => {
                        if self
                            .execution
                            .current_source_line_for_execution(ExecutionId::MAIN)
                            .is_some_and(|line| line >= target_line)
                        {
                            self.paused_barrier_reached = true;
                        }
                    }
                    ExecutionEvent::ScopeExited { .. } => {}
                }
            }
            match event {
                ExecutionEvent::ScopeExited {
                    execution,
                    scope,
                    value,
                } => {
                    self.finish_scoped_call(execution, scope, value, None)?;
                }
                ExecutionEvent::Call { execution, call } if execution.is_main() => {
                    match {
                        let outcome = self.call_native(execution, &call)?;
                        self.drain_submissions(execution, None)?;
                        outcome
                    } {
                        StoryCallOutcome::Control(StoryControl::ScopeEntered) => {}
                        StoryCallOutcome::PendingStorage => return Ok(None),
                        StoryCallOutcome::Control(StoryControl::Navigate(request)) => {
                            self.pending.push_back((
                                execution,
                                StoryRuntimeEvent::Effect(StoryEffect::Navigate(request)),
                                None,
                            ));
                            return self.pop_pending();
                        }
                        StoryCallOutcome::Return(value) => {
                            self.execution.resume(ExecutionId::MAIN, value)?
                        }
                        StoryCallOutcome::Control(StoryControl::SpawnTask { kind, closure }) => {
                            let mode = Self::plan_mode_for(kind);
                            let task = self.build_plan(ExecutionId::MAIN, mode, &closure)?;
                            self.execution
                                .resume(ExecutionId::MAIN, Value::Task(task.task_handle()))?;
                            if self.has_pending_native_io() {
                                return Ok(None);
                            }
                            if let Some(event) = self.pop_pending()? {
                                return Ok(Some(event));
                            }
                        }
                        StoryCallOutcome::Control(StoryControl::BeginChoice {
                            prompt,
                            prompt_is_template,
                            closure,
                        }) => {
                            let prompt_text = prompt_is_template
                                .then(|| self.execution.last_text_record_for(&prompt))
                                .flatten();
                            let builder_handle = Value::Handle {
                                type_id: CHOICE_BUILDER_HANDLE_TYPE,
                                id: self.execution.next_execution_handle(),
                            };
                            let builder_task = self.execution.spawn_with_args(
                                &closure,
                                vec![builder_handle],
                                ExecutionMode::Interactive,
                            )?;
                            self.choices.push(ChoiceFrame {
                                caller: ExecutionId::MAIN,
                                state: ChoiceBuildState::Collecting {
                                    builder_task,
                                    prompt,
                                    prompt_text,
                                    options: Vec::new(),
                                    pending_options: std::collections::BTreeMap::new(),
                                    next_pending_option: 0,
                                },
                            });
                        }
                        StoryCallOutcome::Control(StoryControl::RandomInt { min, max }) => {
                            self.pending
                                .push_back((execution, StoryRuntimeEvent::RandomInt { min, max }, None));
                            return self.pop_pending();
                        }
                        StoryCallOutcome::Control(StoryControl::OpenUi {
                            target,
                            origin,
                            arguments,
                        }) => {
                            let arguments = arguments
                                .iter()
                                .map(|value| {
                                    self.execution
                                        .encode_ui_payload(value)
                                        .map_err(StoryHostError::Native)
                                })
                                .collect::<Result<Vec<_>, _>>()?;
                            self.pending.push_back((
                                execution,
                                StoryRuntimeEvent::OpenUi {
                                    target,
                                    origin,
                                    arguments,
                                },
                                None,
                            ));
                            return self.pop_pending();
                        }
                        StoryCallOutcome::Control(StoryControl::AwaitOperation { operation }) => {
                            self.await_operation(execution, operation)?;
                        }
                        StoryCallOutcome::Control(StoryControl::CancelOperation { operation }) => {
                            self.cancel_operation(operation)?;
                            self.execution.resume(execution, Value::Unit)?;
                        }
                        StoryCallOutcome::Control(StoryControl::WaitTask { task }) => {
                            self.await_task(
                                ExecutionId::MAIN,
                                ExecutionId::from_task_handle(task),
                            )?;
                        }
                        StoryCallOutcome::Control(
                            control @ (StoryControl::BeginChoiceOption { .. }
                            | StoryControl::CommitChoiceOption { .. }
                            | StoryControl::SetChoiceParameters { .. }
                            | StoryControl::EnableChoiceOption { .. }
                            | StoryControl::EnterScope { .. }),
                        ) => {
                            return Err(StoryRuntimeError::UnexpectedMainControl(control));
                        }
                    }
                }
                ExecutionEvent::Statement { execution, value } if execution.is_main() => {
                    let statement = value;
                    self.host.handle_statement(&statement)?;
                    self.drain_submissions(ExecutionId::MAIN, None)?;
                    if let Some(event) = self.pop_pending()? {
                        return Ok(Some(event));
                    }
                }
                event @ (ExecutionEvent::Call { .. }
                | ExecutionEvent::Statement { .. }
                | ExecutionEvent::Completed { .. })
                    if !event.execution().is_main() =>
                {
                    if let Some(event) = self.handle_task_event(event)? {
                        return Ok(Some(event));
                    }
                }
                ExecutionEvent::Completed { execution, value } if execution.is_main() => {
                    self.dialogue_voice_cues.remove(&execution);
                    return Ok(Some(StoryRuntimeEvent::Completed(value)));
                }
                _ => unreachable!("execution event guard must classify main or child execution"),
            }
            if let Some(event) = self.pop_pending()? {
                return Ok(Some(event));
            }
            if self.prunable_entries >= PRUNE_THRESHOLD {
                self.prune_completed_state();
            }
        }
    }
}
