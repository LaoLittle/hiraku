//! Semantic host boundaries, request ownership, and response consumption.

use hiraku_script::Value;

use crate::script::capabilities::StoryEffect;
use crate::script::capabilities::ui_roles::UiTarget;
use crate::script::execution_runtime::{ExecutionId, ExecutionMode};
use crate::script::story::{ScriptRequestId, ScriptResponse};
use crate::script::story_runtime::{
    BoundaryContinuation, BoundaryKind, ChoiceBuildState, EffectInstanceId, PendingBoundary,
    PendingNavigation, PreparedUiReply, ResponseDisposition, StoryRuntime, StoryRuntimeError,
    StoryRuntimeEvent,
};

impl StoryRuntime {
    /// Reconstruct the exact semantic boundary, never a guessed dialogue wait.
    pub(crate) fn restored_boundary_event(&self) -> Option<StoryRuntimeEvent> {
        if self.navigation.is_some() {
            return None;
        }
        let boundary = self.boundary.as_ref()?;
        Some(match &boundary.kind {
            BoundaryKind::Wait(wait) => StoryRuntimeEvent::Wait(wait.clone()),
            BoundaryKind::OpenUi { target, arguments } => StoryRuntimeEvent::OpenUi {
                target: target.clone(),
                origin: match (&target, boundary.continuation) {
                    (UiTarget::Component(_), BoundaryContinuation::Resume(execution)) => {
                        self.execution.native_source(execution).map(str::to_owned)
                    }
                    _ => None,
                },
                arguments: arguments.clone(),
            },
            BoundaryKind::RandomInt { min, max } => StoryRuntimeEvent::RandomInt {
                min: *min,
                max: *max,
            },
            BoundaryKind::Choice => {
                let ChoiceBuildState::AwaitingSelection {
                    prompt, options, ..
                } = &self.choices.last()?.state
                else {
                    return None;
                };
                StoryRuntimeEvent::Choice {
                    prompt: prompt.clone(),
                    options: options.iter().map(|option| option.label.clone()).collect(),
                    enabled: options.iter().map(|option| option.enabled).collect(),
                    parameters: options
                        .iter()
                        .map(|option| option.parameters.clone())
                        .collect(),
                }
            }
        })
    }

    pub(crate) fn accepts_choice_response(&self, value: &Value) -> bool {
        if self.navigation.is_some() {
            return false;
        }
        if !matches!(
            self.boundary.as_ref().map(|boundary| &boundary.kind),
            Some(BoundaryKind::Choice)
        ) {
            return false;
        }
        let Some(ChoiceBuildState::AwaitingSelection { options, .. }) =
            self.choices.last().map(|frame| &frame.state)
        else {
            return false;
        };
        let Value::Int(index) = value else {
            return false;
        };
        usize::try_from(*index)
            .ok()
            .and_then(|idx| options.get(idx))
            .is_some_and(|option| option.enabled)
    }

    /// Validates a response against the active boundary without mutating VM state.
    pub(crate) fn accepts_boundary_response(&self, value: &Value) -> bool {
        if self.navigation.is_some() {
            return false;
        }
        let Some(boundary) = self.boundary.as_ref() else {
            return false;
        };
        match &boundary.kind {
            BoundaryKind::Choice => self.accepts_choice_response(value),
            BoundaryKind::Wait(_) => matches!(value, Value::Unit),
            BoundaryKind::RandomInt { min, max } => {
                matches!(value, Value::Int(value) if value >= min && value < max)
            }
            BoundaryKind::OpenUi { target, .. } => match boundary.continuation {
                BoundaryContinuation::Resume(execution) => {
                    self.execution
                        .ui_result_matches(execution, target.literal(), value)
                }
                _ => false,
            },
        }
    }

    /// Deterministic replay/random path. Host transport must use consume_response.
    pub(crate) fn resume(&mut self, value: Value) -> Result<(), StoryRuntimeError> {
        if self.navigation.is_some() {
            return Err(StoryRuntimeError::NavigationPending);
        }
        if self.boundary.is_none() {
            return Err(StoryRuntimeError::NotBlocked);
        }
        if !self.accepts_boundary_response(&value) {
            return Err(StoryRuntimeError::InvalidResponse);
        }
        self.resume_boundary(value)
    }

    fn resume_boundary(&mut self, value: Value) -> Result<(), StoryRuntimeError> {
        let boundary = self
            .boundary
            .as_ref()
            .ok_or(StoryRuntimeError::NotBlocked)?;
        match boundary.continuation {
            BoundaryContinuation::Choice => {
                let Some(frame) = self.choices.last_mut() else {
                    return Err(StoryRuntimeError::InvalidChoice);
                };
                if !self.execution.is_waiting_for_host(frame.caller) {
                    return Err(StoryRuntimeError::NotBlocked);
                }
                let Value::Int(selected) = value else {
                    return Err(StoryRuntimeError::InvalidChoice);
                };
                let ChoiceBuildState::AwaitingSelection { options, .. } = &frame.state else {
                    return Err(StoryRuntimeError::InvalidChoice);
                };
                let selected =
                    usize::try_from(selected).map_err(|_| StoryRuntimeError::InvalidChoice)?;
                let body = options
                    .get(selected)
                    .ok_or(StoryRuntimeError::InvalidChoice)?
                    .body
                    .clone();
                let task = self.execution.spawn(&body, ExecutionMode::Interactive)?;
                frame.state = ChoiceBuildState::RunningBranch { task, selected };
            }
            BoundaryContinuation::Resume(execution) => {
                self.execution.resume(execution, value)?;
            }
            BoundaryContinuation::Unpause(execution) => {
                if !self.execution.is_paused(execution) {
                    return Err(StoryRuntimeError::NotBlocked);
                }
                self.execution.unpause(execution)?;
            }
        }
        self.boundary = None;
        self.prepared_ui_reply = None;
        Ok(())
    }

    pub(crate) fn pending_request(&self) -> Option<ScriptRequestId> {
        self.boundary.as_ref().and_then(|boundary| boundary.request)
    }

    pub(crate) fn awaits_choice(&self, request: ScriptRequestId) -> bool {
        self.boundary.as_ref().is_some_and(|boundary| {
            boundary.request == Some(request) && matches!(boundary.kind, BoundaryKind::Choice)
        })
    }

    pub(crate) fn owns_request(&self, request: ScriptRequestId) -> bool {
        self.pending_request() == Some(request) || self.task_requests.contains_key(&request)
    }

    fn foreground_execution(&self, execution: ExecutionId, depth: usize) -> bool {
        execution.is_main()
            || self.is_choice_branch(execution)
            || (depth > 0
                && (self.task_waiters.get(&execution).is_some_and(|waiters| {
                    waiters
                        .iter()
                        .any(|waiter| self.foreground_execution(*waiter, depth - 1))
                }) || self.plans.iter().any(|(parent, plan)| {
                    plan.child_tasks.contains(&execution)
                        && self.foreground_execution(*parent, depth - 1)
                })))
    }

    pub(crate) fn is_foreground_effect_request(&self, request: ScriptRequestId) -> bool {
        let Some(instance) = self.task_requests.get(&request) else {
            return false;
        };
        let Some((task, _)) = self.effect_routes.get(instance) else {
            return false;
        };
        let depth = self.task_waiters.len() + self.plans.len() + 1;
        self.foreground_execution(*task, depth)
            && (self.task_waiters.contains_key(task)
                || self
                    .plans
                    .values()
                    .any(|plan| plan.child_tasks.contains(task)))
            || self
                .effect_operations
                .get(instance)
                .and_then(|id| self.operations.get(id))
                .is_some_and(|operation| {
                    operation
                        .waiters
                        .iter()
                        .any(|waiter| self.foreground_execution(*waiter, depth))
                })
    }

    /// Only a joined presentation can claim input. Latching all its group's
    /// operations also reaches a concurrent nonblocking motion.
    pub(crate) fn click_skip_foreground(&mut self) -> bool {
        let group = self.task_requests.iter().find_map(|(request, instance)| {
            let operation = self.operations.get(self.effect_operations.get(instance)?)?;
            match operation.click_finish {
                super::ClickFinish::Group(token) if self.host.context.scopes.click_scope_state(token).is_some()
                    && self.is_foreground_effect_request(*request) => Some(token),
                _ => None,
            }
        });
        let Some((token, first)) = group.and_then(|token| {
            Some((token, self.host.context.scopes.skip_click_scope(token)?))
        }) else { return false };
        for (_, operation) in self.operations.range_mut(first..) {
            if operation.click_finish == super::ClickFinish::Group(token) {
                operation.click_finish = super::ClickFinish::Requested;
            }
        }
        true
    }

    pub(crate) fn click_finish_requested(&self, request: ScriptRequestId) -> bool {
        self.task_requests.get(&request)
            .and_then(|instance| self.effect_operations.get(instance))
            .and_then(|operation| self.operations.get(operation))
            .is_some_and(|op| op.click_finish == super::ClickFinish::Requested)
    }

    pub(crate) fn foreground_wait_request(&self) -> Option<ScriptRequestId> {
        self.active_task_effects
            .values()
            .find_map(|effects| {
                effects.iter().find_map(|(instance, effect)| {
                    if !matches!(effect, StoryEffect::Delay { .. }) {
                        return None;
                    }
                    self.effect_routes
                        .get(instance)
                        .and_then(|(_, request)| *request)
                        .filter(|request| self.is_foreground_effect_request(*request))
                })
            })
            .or_else(|| self.pending_request())
    }

    pub(crate) fn bind_boundary_request(
        &mut self,
        request: ScriptRequestId,
    ) -> Result<(), StoryRuntimeError> {
        if self.owns_request(request) || self.navigation.is_some() {
            return Err(StoryRuntimeError::InvalidRequestBinding);
        }
        let boundary = self
            .boundary
            .as_mut()
            .ok_or(StoryRuntimeError::NotBlocked)?;
        if boundary.request.is_some() {
            return Err(StoryRuntimeError::InvalidRequestBinding);
        }
        boundary.request = Some(request);
        Ok(())
    }

    pub(crate) fn supersede_effect_request(
        &mut self,
        request: ScriptRequestId,
    ) -> Result<(), StoryRuntimeError> {
        let Some(instance) = self.task_requests.get(&request).copied() else {
            return Ok(());
        };
        if let Some(operation) = self.effect_operations.get(&instance).copied() {
            self.cancel_operation(operation)
        } else {
            self.complete_task_effect(instance)
        }
    }

    pub(crate) fn bind_effect_request(
        &mut self,
        request: ScriptRequestId,
        instance: EffectInstanceId,
    ) -> Result<(), StoryRuntimeError> {
        if self.owns_request(request) || self.navigation.is_some() {
            return Err(StoryRuntimeError::InvalidRequestBinding);
        }
        let (_, binding) = self
            .effect_routes
            .get_mut(&instance)
            .ok_or(StoryRuntimeError::UnknownEffectInstance(instance))?;
        if binding.is_some() {
            return Err(StoryRuntimeError::InvalidRequestBinding);
        }
        *binding = Some(request);
        self.task_requests.insert(request, instance);
        Ok(())
    }

    /// Validate before presentation starts closing, retaining the decoded value
    /// until that same request's fade/removal actually completes.
    pub(crate) fn prepare_ui_response(
        &mut self,
        request: ScriptRequestId,
        payload: &crate::script::ui::UiPayload,
    ) -> bool {
        if self.navigation.is_some() {
            return false;
        }
        let Some(boundary) = self
            .boundary
            .as_ref()
            .filter(|boundary| boundary.request == Some(request))
        else {
            return false;
        };
        let BoundaryKind::OpenUi { target, .. } = &boundary.kind else {
            return false;
        };
        let BoundaryContinuation::Resume(execution) = boundary.continuation else {
            return false;
        };
        if !self.execution.is_waiting_for_host(execution) {
            return false;
        }
        if let Some(prepared) = &self.prepared_ui_reply {
            return prepared.request == request && &prepared.payload == payload;
        }
        let Ok(value) = self.execution.decode_ui_payload(payload) else {
            return false;
        };
        if !self
            .execution
            .ui_result_matches(execution, target.literal(), &value)
        {
            return false;
        }
        self.prepared_ui_reply = Some(PreparedUiReply {
            request,
            payload: payload.clone(),
            value,
        });
        true
    }

    pub(crate) fn consume_response(
        &mut self,
        request: ScriptRequestId,
        response: &ScriptResponse,
    ) -> Result<ResponseDisposition, StoryRuntimeError> {
        if !self.owns_request(request) || self.navigation.is_some() {
            return Ok(ResponseDisposition::Stale);
        }
        if let Some(instance) = self.task_requests.get(&request).copied() {
            if !matches!(response, ScriptResponse::Continue) {
                return Ok(ResponseDisposition::Rejected);
            }
            self.complete_task_effect(instance)?;
            return Ok(ResponseDisposition::TaskCompleted);
        }
        let boundary = self
            .boundary
            .as_ref()
            .ok_or(StoryRuntimeError::NotBlocked)?;
        let suspended = match boundary.continuation {
            BoundaryContinuation::Choice => self.choices.last().is_some_and(|frame| {
                matches!(frame.state, ChoiceBuildState::AwaitingSelection { .. })
                    && self.execution.is_waiting_for_host(frame.caller)
            }),
            BoundaryContinuation::Resume(execution) => {
                self.execution.is_waiting_for_host(execution)
            }
            BoundaryContinuation::Unpause(execution) => self.execution.is_paused(execution),
        };
        if !suspended {
            return Ok(ResponseDisposition::Rejected);
        }
        let value = match (&boundary.kind, response) {
            (BoundaryKind::Wait(_), ScriptResponse::Continue) => Value::Unit,
            (
                BoundaryKind::Choice,
                ScriptResponse::Choice(crate::state::StoredValue::Int(index)),
            ) if self.accepts_choice_response(&Value::Int(*index)) => Value::Int(*index),
            (BoundaryKind::OpenUi { .. }, ScriptResponse::UiResult(payload)) => {
                if let Some(prepared) = &self.prepared_ui_reply {
                    if prepared.request != request || &prepared.payload != payload {
                        return Ok(ResponseDisposition::Rejected);
                    }
                    self.prepared_ui_reply
                        .take()
                        .expect("checked prepared reply")
                        .value
                } else {
                    let Ok(value) = self.execution.decode_ui_payload(payload) else {
                        return Ok(ResponseDisposition::Rejected);
                    };
                    let BoundaryContinuation::Resume(execution) = boundary.continuation else {
                        return Ok(ResponseDisposition::Rejected);
                    };
                    let BoundaryKind::OpenUi { target, .. } = &boundary.kind else {
                        unreachable!()
                    };
                    if !self
                        .execution
                        .ui_result_matches(execution, target.literal(), &value)
                    {
                        return Ok(ResponseDisposition::Rejected);
                    }
                    value
                }
            }
            _ => return Ok(ResponseDisposition::Rejected),
        };
        self.resume_boundary(value)?;
        Ok(ResponseDisposition::BoundaryResumed)
    }

    pub(crate) fn navigation_pending(&self) -> bool {
        self.navigation.is_some()
    }

    /// Preparation has no authority to discard source executions or host waits.
    /// Calls can fall through on failure; terminal jumps require an explicit retry.
    pub(crate) fn navigation_failed(&mut self) {
        if let Some(navigation) = &mut self.navigation {
            if navigation.request.kind == crate::script::navigation::NavigationKind::Call {
                self.navigation = None;
            } else {
                navigation.failed = true;
            }
        }
    }

    pub(crate) fn retry_navigation(&mut self) -> bool {
        let Some(navigation) = &mut self.navigation else {
            return false;
        };
        if !navigation.failed {
            return false;
        }
        navigation.failed = false;
        navigation.retry = true;
        true
    }

    /// The prepared destination now owns execution; a retained call frame can
    /// continue at its already-completed native call when the callee returns.
    #[cfg(test)]
    pub(crate) fn navigation_committed(&mut self) {
        self.navigation = None;
    }

    pub(crate) fn suspend_navigation_for(
        &mut self,
        event: &StoryRuntimeEvent,
        execution: ExecutionId,
    ) {
        if let StoryRuntimeEvent::Effect(StoryEffect::Navigate(request)) = event {
            self.navigation = Some(PendingNavigation {
                request: request.clone(),
                execution,
                failed: false,
                retry: false,
            });
        }
    }

    pub(crate) fn suspend_navigation(&mut self, event: &StoryRuntimeEvent) {
        if self.navigation.is_none() {
            self.suspend_navigation_for(event, ExecutionId::MAIN);
        }
    }

    /// Returns whether the story currently owns a host-side wait boundary.
    ///
    /// ECS completions can arrive after navigation or state restoration has
    /// invalidated their request. Callers must use this boundary state to
    /// discard such late completions instead of treating them as VM failures.
    #[cfg(test)]
    pub(crate) fn is_waiting_for_host_response(&self) -> bool {
        self.boundary.is_some()
    }

    /// A movie owns interaction until its matching host completion arrives.
    pub(crate) fn blocks_ui_input(&self) -> bool {
        self.active_task_effects.values().any(|effects| {
            effects.iter().any(|(instance, effect)| {
                matches!(effect, StoryEffect::MovieBackground { .. })
                    && self
                        .effect_operations
                        .get(instance)
                        .and_then(|operation| self.operations.get(operation))
                        .is_some_and(|state| !state.waiters.is_empty())
            })
        })
    }

    /// The only arming path for host waits, including restored events.
    pub(crate) fn mark_host_boundary(
        &mut self,
        event: &StoryRuntimeEvent,
        execution: ExecutionId,
    ) -> Result<(), StoryRuntimeError> {
        if self.boundary.is_some() {
            return Ok(());
        }
        let (kind, continuation) = match event {
            StoryRuntimeEvent::Wait(wait) => {
                self.execution.pause(execution)?;
                (
                    BoundaryKind::Wait(wait.clone()),
                    BoundaryContinuation::Unpause(execution),
                )
            }
            StoryRuntimeEvent::OpenUi {
                target, arguments, ..
            } => (
                BoundaryKind::OpenUi {
                    target: target.clone(),
                    arguments: arguments.clone(),
                },
                BoundaryContinuation::Resume(execution),
            ),
            StoryRuntimeEvent::RandomInt { min, max } => (
                BoundaryKind::RandomInt {
                    min: *min,
                    max: *max,
                },
                BoundaryContinuation::Resume(execution),
            ),
            StoryRuntimeEvent::Choice { .. } => {
                (BoundaryKind::Choice, BoundaryContinuation::Choice)
            }
            _ => return Ok(()),
        };
        self.prepared_ui_reply = None;
        self.boundary = Some(PendingBoundary {
            kind,
            continuation,
            request: None,
        });
        Ok(())
    }

    pub(crate) fn pop_pending(&mut self) -> Result<Option<StoryRuntimeEvent>, StoryRuntimeError> {
        if self.boundary.is_some()
            && self.pending.front().is_some_and(|(_, event, _)| {
                matches!(
                    event,
                    StoryRuntimeEvent::Wait(_)
                        | StoryRuntimeEvent::OpenUi { .. }
                        | StoryRuntimeEvent::Choice { .. }
                        | StoryRuntimeEvent::RandomInt { .. }
                )
            })
        {
            return Ok(None);
        }
        let Some((execution, event, provenance)) = self.pending.pop_front() else {
            return Ok(None);
        };
        self.last_event_provenance = provenance;
        self.mark_host_boundary(&event, execution)?;
        self.suspend_navigation_for(&event, execution);
        Ok(Some(event))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::capabilities::compile_story_bytecode;

    #[test]
    fn random_int_enforces_exclusive_upper_bound_without_consuming_boundary() {
        let code = compile_story_bytecode(
            "random_bounds.hks",
            r#"
                let roll = randomInt(2, 5)
                log("roll:" + roll.toString())
            "#,
        )
        .expect("compile randomInt script");
        let mut story = StoryRuntime::new(code).expect("start runtime");
        assert!(!story.accepts_boundary_response(&Value::Int(2)));

        assert_eq!(
            story.step().expect("reach randomInt"),
            Some(StoryRuntimeEvent::RandomInt { min: 2, max: 5 })
        );

        assert!(!story.accepts_boundary_response(&Value::Int(1)));
        assert!(!story.accepts_boundary_response(&Value::Int(5)));
        assert!(!story.accepts_boundary_response(&Value::Unit));
        assert!(story.accepts_boundary_response(&Value::Int(2)));
        assert!(story.accepts_boundary_response(&Value::Int(4)));

        assert!(matches!(
            story.resume(Value::Int(5)),
            Err(StoryRuntimeError::InvalidResponse)
        ));
        assert!(matches!(
            story.resume(Value::Int(1)),
            Err(StoryRuntimeError::InvalidResponse)
        ));
        assert!(story.is_waiting_for_host_response());

        story
            .resume(Value::Int(4))
            .expect("exclusive max - 1 must be accepted");
        assert_eq!(
            story.step().expect("resume after valid randomInt"),
            Some(StoryRuntimeEvent::Effect(StoryEffect::Log("roll:4".into())))
        );
    }

    #[test]
    fn choice_response_validation_checks_boundary_state_and_enabled_options() {
        let code = compile_story_bytecode(
            "choice_bounds.hks",
            r#"
                choice {
                    prompt("Pick")
                    option("Locked").enable(false) { log("locked") }
                    option("Open") { log("open") }
                }
                log("done")
            "#,
        )
        .expect("compile choice script");
        let mut story = StoryRuntime::new(code).expect("start runtime");

        assert!(!story.accepts_choice_response(&Value::Int(0)));
        assert!(!story.accepts_choice_response(&Value::Int(1)));

        assert!(matches!(
            story.step().expect("reach choice"),
            Some(StoryRuntimeEvent::Choice { .. })
        ));

        assert!(!story.accepts_choice_response(&Value::Int(-1)));
        assert!(!story.accepts_choice_response(&Value::Int(0)));
        assert!(story.accepts_choice_response(&Value::Int(1)));
        assert!(!story.accepts_choice_response(&Value::Int(2)));
        assert!(!story.accepts_choice_response(&Value::String("1".into())));

        assert!(!story.accepts_boundary_response(&Value::Int(0)));
        assert!(story.accepts_boundary_response(&Value::Int(1)));

        assert!(matches!(
            story.resume(Value::Int(0)),
            Err(StoryRuntimeError::InvalidResponse)
        ));
        assert!(story.is_waiting_for_host_response());

        story
            .resume(Value::Int(1))
            .expect("enabled option must be accepted");
        assert!(!story.accepts_choice_response(&Value::Int(1)));
        assert_eq!(
            story.step().expect("branch executes"),
            Some(StoryRuntimeEvent::Effect(StoryEffect::Log("open".into())))
        );
    }

    #[test]
    fn wait_boundary_validation_accepts_only_unit() {
        let code = compile_story_bytecode("dialogue_wait.hks", "\"hello\"")
            .expect("compile dialogue script");
        let mut story = StoryRuntime::new(code).expect("start runtime");
        loop {
            if matches!(
                story.step().expect("step to wait"),
                Some(StoryRuntimeEvent::Wait(_))
            ) {
                break;
            }
        }
        assert!(story.accepts_boundary_response(&Value::Unit));
        assert!(!story.accepts_boundary_response(&Value::Int(0)));
        assert!(!story.accepts_choice_response(&Value::Int(0)));
    }

    #[test]
    fn option_builder_callable_chain_preserves_params_localization_and_must_consume() {
        let code = compile_story_bytecode(
            "option_builder.hks",
            r#"
                let hasOfficeKey = false
                let picked = choice {
                    prompt("调查哪里？")
                    option("是#id[opt.formal]")
                        .enable(hasOfficeKey)
                        .params(.{ tag: "locked", hint: "需要办公室钥匙" }) {
                        log("office")
                    }

                    let second = option("生物教室").params(.{ tag: "lab" })
                    second {
                        log("lab")
                    }
                }
                log("picked:" + picked.toString())
            "#,
        )
        .expect("compile option builder script");
        let mut story = StoryRuntime::new(code).expect("start runtime");

        let Some(StoryRuntimeEvent::Choice {
            prompt,
            options,
            enabled,
            parameters,
        }) = story.step().expect("reach choice")
        else {
            panic!("expected Choice event");
        };

        assert_eq!(prompt, "调查哪里？");
        assert_eq!(options, vec!["是".to_string(), "生物教室".to_string()]);
        assert_eq!(enabled, vec![false, true]);
        assert!(parameters[0].is_some());
        assert!(parameters[1].is_some());

        // Verify eager LocalizableText capture was not clobbered by `.params(...)` strings.
        let Some(super::ChoiceBuildState::AwaitingSelection {
            options: stored_opts,
            ..
        }) = story.choices.last().map(|f| &f.state)
        else {
            panic!("expected AwaitingSelection frame");
        };
        assert_eq!(stored_opts.len(), 2);
        assert!(
            stored_opts[0]
                .text
                .as_ref()
                .is_some_and(|t| format!("{t:?}").contains("opt.formal")),
            "expected preserved #id[opt.formal] on first option, got: {:?}",
            stored_opts[0].text
        );

        story.resume(Value::Int(1)).expect("select second option");
        assert_eq!(
            story.step().expect("run branch"),
            Some(StoryRuntimeEvent::Effect(StoryEffect::Log("lab".into())))
        );
        assert_eq!(
            story.step().expect("after choice"),
            Some(StoryRuntimeEvent::Effect(StoryEffect::Log("picked:1".into())))
        );

        // Unconsumed `OptionBuilder` (missing `{ ... }`) must fail compilation.
        let err = compile_story_bytecode(
            "unconsumed_option.hks",
            r#"
                choice {
                    prompt("Pick")
                    option("孤儿选项").enable(true)
                }
            "#,
        )
        .expect_err("expected compile error for unconsumed OptionBuilder");
        assert!(
            err.contains("unused `OptionBuilder`"),
            "expected unused OptionBuilder diagnostic, got: {err}"
        );
    }
}
