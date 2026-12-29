//! Native dispatch and submission translation for the story policy.

use hiraku_script::Value;

use crate::script::capabilities::{
    CHOICE_BUILDER_HANDLE_TYPE, NativeSubmission, OPTION_BUILDER_HANDLE_TYPE, StoryCallOutcome,
    StoryControl, StoryEffect, StoryHostError,
};
use crate::script::execution_runtime::{ExecutionEvent, ExecutionId, ExecutionMode};
use crate::script::story_runtime::{
    ChoiceBuildState, ChoiceFrame, ChoiceOption, ClickFinish, EffectInstanceId, OperationState,
    PendingChoiceOption, PlanMode, SessionPlan, StoryRuntime, StoryRuntimeError,
    StoryRuntimeEvent, animation_effect,
};

impl StoryRuntime {
    pub(crate) fn call_native(
        &mut self,
        execution: ExecutionId,
        call: &hiraku_script::BuiltinCall,
    ) -> Result<StoryCallOutcome, StoryHostError> {
        let outcome = self.call_native_inner(execution, call)?;
        if matches!(outcome, StoryCallOutcome::Control(_)) {
            self.dialogue_voice_cues.remove(&execution);
        }
        let StoryCallOutcome::Control(StoryControl::EnterScope { scope, body }) = outcome else {
            return Ok(outcome);
        };
        let token = self
            .host
            .reserve_scope()
            .map_err(|error| StoryHostError::Native(error.to_string()))?;
        let native = self
            .execution
            .enter_scoped(execution, token, body)
            .map_err(|error| StoryHostError::Native(error.to_string()))?;
        self.host.enter_scope(token, execution, scope);
        match native {
            Some(call) => self.call_native(execution, &call),
            None => Ok(StoryCallOutcome::Control(StoryControl::ScopeEntered)),
        }
    }

    fn call_native_inner(
        &mut self,
        execution: ExecutionId,
        call: &hiraku_script::BuiltinCall,
    ) -> Result<StoryCallOutcome, StoryHostError> {
        self.host.ensure_execution(execution);
        let component_call = self.host.uses_component_origin(call.builtin);
        let origin = if component_call {
            self.execution.native_source(execution)
        } else {
            self.execution.script_for_execution(execution)
        };
        self.host.ensure_origin(
            origin
                .or_else(|| self.execution.current_script())
                .or_else(|| self.execution.entry_path()),
        );
        let replay_policy = self.host.native_replay_policy(call.builtin);
        if self.native_replay.is_some()
            && replay_policy == Some(hiraku_script::NativeReplayPolicy::Skip)
        {
            return Ok(StoryCallOutcome::Return(Value::Unit));
        }
        if replay_policy != Some(hiraku_script::NativeReplayPolicy::RecordResult) {
            return self.call_native_storage(execution, call, None);
        }
        let name = self
            .host
            .native_name(call.builtin)
            .ok_or(StoryHostError::InvalidArguments(
                "recorded native has no registered name",
            ))?;
        let symbols = self.execution.canonical_symbols();
        let arguments = call
            .receiver
            .iter()
            .filter(|_| self.host.has_native_receiver(call.builtin))
            .chain(call.arguments.iter().map(|arg| &arg.value))
            .map(|value| match value {
                Value::Handle { type_id, id } => {
                    Ok(hiraku_script::hson::HsonValue::Map(hiraku_script::hson::HsonMap::from([(
                        "nativeHandle".into(),
                        hiraku_script::hson::HsonValue::Array(vec![
                            hiraku_script::hson::HsonValue::Unsigned(*type_id as u64),
                            hiraku_script::hson::HsonValue::Unsigned(*id),
                        ]),
                    )])))
                }
                _ => hiraku_script::persistence::to_value(value, symbols),
            })
            .collect::<Result<Vec<_>, _>>();
        let signature = arguments
            .ok()
            .and_then(|args| hiraku_script::hson::to_string(&args).ok())
            .map(|args| crate::script::replay::ReplayPoint {
                script: self
                    .execution
                    .script_for_execution(execution)
                    .or_else(|| self.execution.current_script())
                    .or_else(|| self.execution.entry_path())
                    .unwrap_or_default()
                    .to_owned(),
                signature: format!("native:{name}:{args}"),
            });
        if let Some(inputs) = self.native_replay.as_mut() {
            let Some((expected, value)) = inputs.pop_front() else {
                return Err(StoryHostError::ReplayDivergence(
                    "replay has no recorded native input".into(),
                ));
            };
            if signature.as_ref() != Some(&expected) {
                return Err(StoryHostError::ReplayDivergence(
                    "replay native input signature changed".into(),
                ));
            }
            self.native_trace.push((expected, value.clone()));
            let crate::state::StoredValue::String(encoded) = value else {
                return Err(StoryHostError::ReplayDivergence(
                    "invalid recorded native input".into(),
                ));
            };
            let value = hiraku_script::hson::parse(&encoded)
                .map_err(|error| StoryHostError::ReplayDivergence(error.to_string()))?;
            let value = hiraku_script::persistence::from_value(value, symbols)
                .map_err(StoryHostError::ReplayDivergence)?;
            if ["Countdown.remaining", "Countdown.elapsed"]
                .iter()
                .any(|name| call.builtin == hiraku_script::native::stable_builtin_id(name))
            {
                self.host
                    .restore_clock_observation(call, &value)
                    .map_err(|error| StoryHostError::ReplayDivergence(error.to_string()))?;
            }
            return Ok(StoryCallOutcome::Return(value));
        }
        self.call_native_storage(execution, call, Some(signature))
    }

    pub(super) fn finish_scoped_call(
        &mut self,
        execution: ExecutionId,
        scope: u64,
        value: Value,
        plan: Option<&SessionPlan>,
    ) -> Result<Vec<StoryRuntimeEvent>, StoryRuntimeError> {
        self.host
            .leave_scope(scope)
            .map_err(|error| StoryHostError::Native(error.to_string()))?;
        self.execution.resume(execution, value)?;
        self.drain_submissions(execution, plan)
    }

    pub(super) fn prepare_effect(
        &mut self,
        task: ExecutionId,
        effect: StoryEffect,
        operation: Option<u64>,
    ) -> Result<StoryRuntimeEvent, StoryRuntimeError> {
        if operation.is_none()
            && !animation_effect(&effect)
            && !matches!(
                effect,
                StoryEffect::Say { .. } | StoryEffect::ContinueDialogue { .. }
            )
        {
            return Ok(StoryRuntimeEvent::Effect(effect));
        }
        let next = self
            .next_effect_instance
            .checked_add(1)
            .ok_or(StoryRuntimeError::EffectInstancesExhausted)?;
        let instance = EffectInstanceId(next);
        self.next_effect_instance = next;
        if let Some(origin) = self
            .execution
            .script_for_execution(task)
            .or_else(|| self.execution.current_script())
            .or_else(|| self.execution.entry_path())
        {
            self.effect_origins.insert(instance, origin.to_owned());
        }
        if let Some(prov) = self.execution.provenance_for_execution(task) {
            self.effect_provenance.insert(instance, prov);
        }
        if let Some(operation) = operation {
            self.operations
                .get_mut(&operation)
                .ok_or(StoryRuntimeError::UnknownOperation(operation))?
                .effects
                .insert(instance);
            self.effect_operations.insert(instance, operation);
        }
        Ok(StoryRuntimeEvent::TaskEffect {
            task,
            instance,
            effect,
        })
    }

    pub(crate) fn dispatch_prepared(&mut self, task: ExecutionId, event: StoryRuntimeEvent) {
        if let StoryRuntimeEvent::TaskEffect {
            instance, effect, ..
        } = &event
        {
            self.active_task_effects
                .entry(task)
                .or_default()
                .insert(*instance, effect.clone());
            self.effect_routes.insert(*instance, (task, None));
            if matches!(effect, StoryEffect::WaitForReveal { page_started: false, .. }) {
                // Keep the semantic wait checkpointable and cancellable. It has no
                // presentation request (and cannot see the old page) until Say.
                return;
            }
        }
        let provenance = match &event {
            StoryRuntimeEvent::TaskEffect { instance, .. } => {
                self.effect_provenance.get(instance).cloned()
            }
            _ => self.execution.provenance_for_execution(task),
        };
        let starts_page = matches!(&event,
            StoryRuntimeEvent::Effect(StoryEffect::Say { .. } | StoryEffect::PresentDialogue { .. })
            | StoryRuntimeEvent::TaskEffect { effect: StoryEffect::Say { .. } | StoryEffect::PresentDialogue { .. }, .. });
        self.pending.push_back((task, event, provenance));
        if starts_page {
            for (&owner, effects) in &mut self.active_task_effects {
                for (&instance, effect) in effects {
                    if let StoryEffect::WaitForReveal { page_started, .. } = effect && !*page_started {
                        *page_started = true;
                        let prov = self.effect_provenance.get(&instance).cloned();
                        self.pending.push_back((owner, StoryRuntimeEvent::TaskEffect {
                            task: owner, instance, effect: effect.clone(),
                        }, prov));
                    }
                }
            }
        }
    }

    fn bind_dialogue_voice(&mut self, task: ExecutionId, submissions: &mut [NativeSubmission]) {
        if submissions.is_empty() { return; }
        if let [NativeSubmission::Operation(op)] = submissions
            && let [StoryEffect::PlayVoice { path, suppressed, channel, .. }] = op.effects.as_slice()
        {
            let source = self.execution.story_call_depth(task);
            self.dialogue_voice_cues.insert(
                task,
                (
                    source,
                    super::DialogueVoiceCue {
                        path: path.clone(),
                        channel: channel.clone(),
                        suppressed: *suppressed,
                    },
                ),
            );
            // The recording remains addressable in history, but a disabled
            // channel must not create a sink or hold an awaited operation.
            if *suppressed { op.effects.clear(); }
            return;
        }

        let site = self.execution.story_site_for_execution(task);
        for submission in submissions.iter_mut() {
            if let NativeSubmission::Effect(
                StoryEffect::Say { reading_site, .. }
                | StoryEffect::ContinueDialogue { reading_site, .. },
            ) = submission
            {
                *reading_site = site.clone();
            }
        }

        // A fluent actor utterance submits its visual patch and its dialogue
        // together. Bind the whole publication, not the first effect in it.
        if let Some((source, cue)) = self.dialogue_voice_cues.remove(&task)
            && source == self.execution.story_call_depth(task)
        {
            for submission in submissions {
                if let NativeSubmission::Effect(
                    StoryEffect::Say { voice, voice_channel, voice_suppressed, .. }
                    | StoryEffect::PresentDialogue { voice, voice_channel, voice_suppressed, .. },
                ) = submission
                {
                    *voice = cue.path;
                    *voice_channel = cue.channel;
                    *voice_suppressed = cue.suppressed;
                    break;
                }
            }
        }
    }

    pub(super) fn drain_submissions(
        &mut self,
        task: ExecutionId,
        plan: Option<&SessionPlan>,
    ) -> Result<Vec<StoryRuntimeEvent>, StoryRuntimeError> {
        self.cancel_stale_sequences(task)?;
        let mut submissions = self.host.drain_submissions();
        self.bind_dialogue_voice(task, submissions.as_mut_slice());
        let mut recorded = Vec::new();
        for submission in submissions {
            let event = match submission {
                NativeSubmission::Operation(submission) => {
                    if submission.id == 0 || self.operations.contains_key(&submission.id) {
                        return Err(StoryRuntimeError::InvalidSnapshot(
                            "duplicate operation identity",
                        ));
                    }
                    let scopes = &self.host.context.scopes;
                    let click_finish = if submission.effects.iter().any(|e| matches!(e,
                        StoryEffect::Delay { .. } | StoryEffect::Picture(_) |
                        StoryEffect::Composition(_) | StoryEffect::WaitPictureReady(_)
                    )) {
                        match scopes.click_scope(task).or_else(|| {
                            let token = plan?.click_group?;
                            Some((token, scopes.click_scope_state(token)?))
                        }) {
                            Some((_, true)) => ClickFinish::Requested,
                            Some((token, false)) => ClickFinish::Group(token),
                            None => ClickFinish::Disabled,
                        }
                    } else {
                        ClickFinish::Disabled
                    };
                    self.operations.insert(
                        submission.id,
                        OperationState {
                            result: submission.result,
                            effects: Default::default(),
                            waiters: Vec::new(),
                            cancelled: false,
                            click_finish,
                        },
                    );
                    for effect in submission.effects {
                        let event = self.prepare_effect(task, effect, Some(submission.id))?;
                        if plan.is_some() {
                            recorded.push(event);
                        } else {
                            self.dispatch_prepared(task, event);
                        }
                    }
                    continue;
                }
                NativeSubmission::Effect(effect) => {
                    if let Some(plan) = plan {
                        if plan.mode == PlanMode::Parallel
                            && matches!(
                                effect,
                                StoryEffect::Say { .. } | StoryEffect::ContinueDialogue { .. }
                            )
                        {
                            continue;
                        }
                        self.prepare_effect(task, effect, None)?
                    } else {
                        StoryRuntimeEvent::Effect(effect)
                    }
                }
                NativeSubmission::Wait(wait) => {
                    if plan.is_some() {
                        continue;
                    }
                    StoryRuntimeEvent::Wait(wait)
                }
            };
            if plan.is_some() {
                recorded.push(event);
            } else {
                self.dispatch_prepared(task, event);
            }
        }
        Ok(recorded)
    }

    pub(crate) fn handle_task_event(
        &mut self,
        event: ExecutionEvent,
    ) -> Result<Option<StoryRuntimeEvent>, StoryRuntimeError> {
        match event {
            ExecutionEvent::Call {
                execution: task,
                call,
            } => match {
                let outcome = self.call_native(task, &call)?;
                self.drain_submissions(task, None)?;
                outcome
            } {
                StoryCallOutcome::Control(StoryControl::ScopeEntered) => {}
                StoryCallOutcome::PendingStorage => return Ok(None),
                StoryCallOutcome::Control(StoryControl::Navigate(mut request)) => {
                    if self.is_choice_branch(task) {
                        request.preload.get_or_insert(false);
                    }
                    let event = StoryRuntimeEvent::Effect(StoryEffect::Navigate(request));
                    self.suspend_navigation_for(&event, task);
                    return Ok(Some(event));
                }
                StoryCallOutcome::Return(value) => {
                    self.execution.resume(task, value)?;
                }
                StoryCallOutcome::Control(StoryControl::SpawnTask { kind, closure })
                    if self.is_active_choice_branch(task) =>
                {
                    let mode = Self::plan_mode_for(kind);
                    let child = self.build_plan(task, mode, &closure)?;
                    self.execution
                        .resume(task, Value::Task(child.task_handle()))?;
                    if self.has_pending_native_io() {
                        return Ok(None);
                    }
                }
                StoryCallOutcome::Control(StoryControl::BeginChoice { closure })
                    if self.is_active_choice_branch(task) =>
                {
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
                        caller: task,
                        state: ChoiceBuildState::Collecting {
                            builder_task,
                            prompt: String::new(),
                            prompt_text: None,
                            prompt_set: false,
                            options: Vec::new(),
                            pending_options: std::collections::BTreeMap::new(),
                            next_pending_option: 0,
                        },
                    });
                }
                StoryCallOutcome::Control(StoryControl::SetChoicePrompt {
                    builder,
                    prompt,
                    prompt_is_template,
                }) => {
                    let prompt_text = prompt_is_template
                        .then(|| self.execution.last_text_record_for(&prompt))
                        .flatten();
                    let Some(ChoiceBuildState::Collecting {
                        builder_task,
                        prompt: slot_prompt,
                        prompt_text: slot_prompt_text,
                        prompt_set,
                        ..
                    }) = self.choices.last_mut().map(|frame| &mut frame.state)
                    else {
                        return Err(StoryRuntimeError::InvalidChoice);
                    };
                    if *builder_task != task || builder != builder_task.task_handle() {
                        return Err(StoryRuntimeError::InvalidChoice);
                    }
                    if *prompt_set {
                        return Err(StoryRuntimeError::Capability(StoryHostError::Native(
                            "choice `prompt(...)` was already set in this `choice` block; it may be called at most once"
                                .into(),
                        )));
                    }
                    *prompt_set = true;
                    *slot_prompt = prompt;
                    *slot_prompt_text = prompt_text;
                    self.execution.resume(task, Value::Unit)?;
                }
                StoryCallOutcome::Control(StoryControl::RandomInt { min, max })
                    if self.is_active_choice_branch(task) =>
                {
                    self.pending
                        .push_back((task, StoryRuntimeEvent::RandomInt { min, max }, None));
                    return self.pop_pending();
                }
                StoryCallOutcome::Control(StoryControl::OpenUi {
                    target,
                    origin,
                    arguments,
                }) if self.is_active_choice_branch(task) => {
                    let arguments = arguments
                        .iter()
                        .map(|value| {
                            self.execution
                                .encode_ui_payload(value)
                                .map_err(StoryHostError::Native)
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    self.pending.push_back((
                        task,
                        StoryRuntimeEvent::OpenUi {
                            target,
                            origin,
                            arguments,
                        },
                        None,
                    ));
                    return self.pop_pending();
                }
                StoryCallOutcome::Control(StoryControl::BeginChoiceOption {
                    builder,
                    label,
                    label_is_template,
                }) => {
                    let text = label_is_template
                        .then(|| self.execution.last_text_record_for(&label))
                        .flatten();
                    let Some(ChoiceBuildState::Collecting {
                        builder_task,
                        pending_options,
                        next_pending_option,
                        ..
                    }) = self.choices.last_mut().map(|frame| &mut frame.state)
                    else {
                        return Err(StoryRuntimeError::InvalidChoice);
                    };
                    if *builder_task != task
                        || builder != builder_task.task_handle()
                        || task.task_handle() > u32::MAX as u64
                        || *next_pending_option > u32::MAX as u64
                    {
                        return Err(StoryRuntimeError::InvalidChoice);
                    }
                    let seq = *next_pending_option;
                    *next_pending_option += 1;
                    let id = (task.task_handle() << 32) | seq;
                    pending_options.insert(
                        id,
                        PendingChoiceOption {
                            label,
                            text,
                            enabled: true,
                            parameters: None,
                        },
                    );
                    self.execution.resume(
                        task,
                        Value::Handle {
                            type_id: OPTION_BUILDER_HANDLE_TYPE,
                            id,
                        },
                    )?;
                }
                StoryCallOutcome::Control(StoryControl::SetChoiceParameters { id, value }) => {
                    let Some(ChoiceBuildState::Collecting {
                        builder_task,
                        pending_options,
                        ..
                    }) = self.choices.last_mut().map(|frame| &mut frame.state)
                    else {
                        return Err(StoryRuntimeError::InvalidChoice);
                    };
                    if *builder_task != task || id >> 32 != task.task_handle() {
                        return Err(StoryRuntimeError::InvalidChoice);
                    }
                    pending_options
                        .get_mut(&id)
                        .ok_or(StoryRuntimeError::InvalidChoice)?
                        .parameters = Some(value);
                    self.execution.resume(
                        task,
                        Value::Handle {
                            type_id: OPTION_BUILDER_HANDLE_TYPE,
                            id,
                        },
                    )?;
                }
                StoryCallOutcome::Control(StoryControl::EnableChoiceOption { id, enabled }) => {
                    let Some(ChoiceBuildState::Collecting {
                        builder_task,
                        pending_options,
                        ..
                    }) = self.choices.last_mut().map(|frame| &mut frame.state)
                    else {
                        return Err(StoryRuntimeError::InvalidChoice);
                    };
                    if *builder_task != task || id >> 32 != task.task_handle() {
                        return Err(StoryRuntimeError::InvalidChoice);
                    }
                    let option = pending_options
                        .get_mut(&id)
                        .ok_or(StoryRuntimeError::InvalidChoice)?;
                    option.enabled = enabled;
                    self.execution.resume(
                        task,
                        Value::Handle {
                            type_id: OPTION_BUILDER_HANDLE_TYPE,
                            id,
                        },
                    )?;
                }
                StoryCallOutcome::Control(StoryControl::CommitChoiceOption { id, closure }) => {
                    let Some(ChoiceBuildState::Collecting {
                        options,
                        builder_task,
                        pending_options,
                        ..
                    }) = self.choices.last_mut().map(|frame| &mut frame.state)
                    else {
                        return Err(StoryRuntimeError::InvalidChoice);
                    };
                    if *builder_task != task || id >> 32 != task.task_handle() {
                        return Err(StoryRuntimeError::InvalidChoice);
                    }
                    let pending = pending_options
                        .remove(&id)
                        .ok_or(StoryRuntimeError::InvalidChoice)?;
                    options.push(ChoiceOption {
                        label: pending.label,
                        text: pending.text,
                        enabled: pending.enabled,
                        parameters: pending.parameters,
                        body: closure,
                    });
                    self.execution.resume(task, Value::Unit)?;
                }
                StoryCallOutcome::Control(StoryControl::WaitTask { task: dependency }) => {
                    self.await_task(task, ExecutionId::from_task_handle(dependency))?;
                }
                StoryCallOutcome::Control(StoryControl::AwaitOperation { operation }) => {
                    self.await_operation(task, operation)?;
                }
                StoryCallOutcome::Control(StoryControl::CancelOperation { operation }) => {
                    self.cancel_operation(operation)?;
                    self.execution.resume(task, Value::Unit)?;
                }
                StoryCallOutcome::Control(control) => {
                    return Err(StoryRuntimeError::UnsupportedTaskControl(control));
                }
            },
            ExecutionEvent::ScopeExited {
                execution,
                scope,
                value,
            } => {
                self.finish_scoped_call(execution, scope, value, None)?;
            }
            ExecutionEvent::Statement {
                execution: task,
                value,
            } => {
                self.host.handle_statement(&value)?;
                self.drain_submissions(task, None)?;
                return self.pop_pending();
            }
            ExecutionEvent::Completed {
                execution: task,
                value,
            } => {
                self.dialogue_voice_cues.remove(&task);
                if self.active_task_effects.get(&task).is_some_and(|effects| {
                    effects
                        .keys()
                        .any(|instance| !self.effect_operations.contains_key(instance))
                }) {
                    self.deferred_task_completions.insert(task, value);
                    return Ok(None);
                }
                if let Some(frame) = self.choices.last_mut()
                    && let ChoiceBuildState::Collecting {
                        builder_task,
                        prompt,
                        prompt_text,
                        options,
                        pending_options,
                        ..
                    } = &frame.state
                    && *builder_task == task
                {
                    if !pending_options.is_empty() {
                        return Err(StoryRuntimeError::InvalidChoice);
                    }
                    self.completed_groups.insert(task);
                    self.prunable_entries = self.prunable_entries.saturating_add(1);
                    let prompt = prompt.clone();
                    let prompt_text = prompt_text.clone();
                    let options = options.clone();
                    let labels = options.iter().map(|option| option.label.clone()).collect();
                    let enabled = options.iter().map(|option| option.enabled).collect();
                    let parameters = options
                        .iter()
                        .map(|option| option.parameters.clone())
                        .collect();
                    frame.state = ChoiceBuildState::AwaitingSelection {
                        prompt: prompt.clone(),
                        prompt_text,
                        options,
                    };
                    return Ok(Some(StoryRuntimeEvent::Choice {
                        parameters,
                        enabled,
                        prompt,
                        options: labels,
                    }));
                }
                if let Some(ChoiceBuildState::RunningBranch {
                    task: branch,
                    selected,
                }) = self.choices.last().map(|frame| &frame.state)
                    && *branch == task
                {
                    let selected = *selected;
                    let frame = self.choices.pop().expect("checked top choice frame");
                    self.completed_groups.insert(task);
                    self.prunable_entries = self.prunable_entries.saturating_add(1);
                    self.execution
                        .resume(frame.caller, Value::Int(selected as i64))?;
                    return Ok(None);
                }
                self.complete_group(task, value)?;
            }
        }
        self.pop_pending()
    }
}
