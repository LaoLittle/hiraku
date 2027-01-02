//! Engine-facing story policy built on the generic execution runtime.
//!
//! It owns story capabilities and wait policy while ECS systems own effects.

use std::collections::{BTreeMap, VecDeque};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum PlanMode { Sequence, Parallel }
use hiraku_script::Value;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::script::execution_runtime::{
    ExecutionEntryImportError, ExecutionEvent, ExecutionId, ExecutionRuntime,
    ExecutionRuntimeError, ExecutionRuntimeSnapshot,
};
use crate::script::capabilities::{
    StoryHostError, NativeSubmission, StoryControl, StoryEffect,
    StoryNativeHost, StoryNativeHostSnapshot, StoryWait,
};
use crate::script::story::ScriptRequestId;
use crate::script::capabilities::ui_roles::UiTarget;

mod boundary;
mod native_dispatch;
mod native_io;
mod scheduling;
mod snapshot;
use native_io::NativeIo;

/// A durable identity for one dispatch, including structurally identical effects.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct EffectInstanceId(u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ResponseDisposition {
    Stale,
    Rejected,
    BoundaryResumed,
    TaskCompleted,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
enum BoundaryKind {
    Wait(StoryWait),
    OpenUi { target: UiTarget, arguments: Vec<crate::script::ui::UiPayload> },
    Choice,
    RandomInt { min: i64, max: i64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum BoundaryContinuation {
    Resume(ExecutionId),
    Unpause(ExecutionId),
    Choice,
}

/// Semantic suspension is durable; the transport token never is.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct PendingBoundary {
    kind: BoundaryKind,
    continuation: BoundaryContinuation,
    #[serde(skip)]
    request: Option<ScriptRequestId>,
}

/// The operation, not the global scene clock, owns its click-to-finish policy.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum ClickFinish {
    #[default]
    Disabled,
    Group(u64),
    Requested,
}

impl ClickFinish {
    fn disabled(&self) -> bool { *self == Self::Disabled }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct OperationState {
    result: Value,
    effects: std::collections::BTreeSet<EffectInstanceId>,
    waiters: Vec<ExecutionId>,
    cancelled: bool,
    #[serde(default, skip_serializing_if = "ClickFinish::disabled")]
    click_finish: ClickFinish,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct PendingPlanSpawn {
    mode: PlanMode,
    closure: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct SessionPlan {
    mode: PlanMode,
    batches: VecDeque<(Vec<StoryRuntimeEvent>, bool, Option<u64>)>,
    waiting_on: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    waiting_on_task: Option<ExecutionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_spawn: Option<PendingPlanSpawn>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    child_tasks: Vec<ExecutionId>,
    motion_revisions: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    clip_motion_revisions: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    placement_revisions: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    click_group: Option<u64>,
}

impl SessionPlan {
    fn new(mode: PlanMode, click_group: Option<u64>) -> Self {
        Self {
            mode,
            batches: VecDeque::new(),
            waiting_on: None,
            waiting_on_task: None,
            pending_spawn: None,
            child_tasks: Vec::new(),
            motion_revisions: BTreeMap::new(),
            clip_motion_revisions: BTreeMap::new(),
            placement_revisions: BTreeMap::new(),
            click_group,
        }
    }

    fn record(
        &mut self,
        events: Vec<StoryRuntimeEvent>,
        barrier: bool,
        host: &StoryNativeHost,
    ) {
        for event in &events {
            let effect = match event {
                StoryRuntimeEvent::TaskEffect { effect, .. }
                | StoryRuntimeEvent::Effect(effect) => effect,
                _ => continue,
            };
            match effect {
                StoryEffect::ActorMotion { actor_id, revision, .. } => {
                    self.motion_revisions.insert(actor_id.clone(), *revision);
                }
                StoryEffect::ActorClipMotion { actor_id, revision, .. } => {
                    self.clip_motion_revisions.insert(actor_id.clone(), *revision);
                }
                StoryEffect::ShowCharacter { actor_id, .. }
                | StoryEffect::SetActorDepth { id: actor_id, .. } => {
                    if let Some(revision) = host.actor_placement_revision(actor_id) {
                        self.placement_revisions.insert(actor_id.clone(), revision);
                    }
                }
                StoryEffect::HideCharacter { actor_id: Some(actor_id), .. }
                | StoryEffect::StopActorMotion { actor_id } => {
                    if let Some(revision) = host.actor_motion_revision(actor_id)
                        && self.motion_revisions.contains_key(actor_id)
                    {
                        self.motion_revisions.insert(actor_id.clone(), revision);
                    }
                    if let Some(revision) = host.actor_clip_motion_revision(actor_id)
                        && self.clip_motion_revisions.contains_key(actor_id)
                    {
                        self.clip_motion_revisions.insert(actor_id.clone(), revision);
                    }
                    if let Some(revision) = host.actor_placement_revision(actor_id)
                        && self.placement_revisions.contains_key(actor_id)
                    {
                        self.placement_revisions.insert(actor_id.clone(), revision);
                    }
                }
                StoryEffect::HideCharacter { actor_id: None, .. } => {
                    for (actor_id, slot) in &mut self.motion_revisions {
                        if let Some(revision) = host.actor_motion_revision(actor_id) {
                            *slot = revision;
                        }
                    }
                    for (actor_id, slot) in &mut self.clip_motion_revisions {
                        if let Some(revision) = host.actor_clip_motion_revision(actor_id) {
                            *slot = revision;
                        }
                    }
                    for (actor_id, slot) in &mut self.placement_revisions {
                        if let Some(revision) = host.actor_placement_revision(actor_id) {
                            *slot = revision;
                        }
                    }
                }
                _ => {}
            }
        }
        if !events.is_empty() {
            self.batches.push_back((events, barrier, None));
        } else if barrier && let Some(last) = self.batches.back_mut() {
            last.1 = true;
        }
    }

    fn record_await(&mut self, operation: u64) {
        self.batches.push_back((Vec::new(), true, Some(operation)));
    }

    fn next(&mut self) -> Option<Vec<StoryRuntimeEvent>> {
        let (mut events, barrier, dependency) = self.batches.pop_front()?;
        self.waiting_on = dependency;
        if self.mode == PlanMode::Parallel && !barrier {
            while let Some((batch, barrier, dependency)) = self.batches.pop_front() {
                events.extend(batch);
                self.waiting_on = dependency;
                if barrier { break; }
            }
        }
        Some(events)
    }

    fn motion_revision(&self, actor: &str) -> Option<u64> {
        self.motion_revisions.get(actor).copied()
    }

    fn clip_motion_revision(&self, actor: &str) -> Option<u64> {
        self.clip_motion_revisions.get(actor).copied()
    }
}

/// Engine-facing whole-story driver. It translates generic VM boundaries into
/// story effects without introducing a second executable representation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct DialogueVoiceCue {
    pub(super) path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) channel: Option<String>,
    #[serde(default)]
    pub(super) suppressed: bool,
}

const PRUNE_THRESHOLD: usize = 64;

pub(crate) struct StoryRuntime {
    event_count: u64,
    native_trace: Vec<(crate::script::replay::ReplayPoint, crate::state::StoredValue)>,
    native_replay: Option<VecDeque<(crate::script::replay::ReplayPoint, crate::state::StoredValue)>>,
    native_io: NativeIo,
    unrecordable_input: bool,
    pub(crate) preload_calls: bool,
    plans: BTreeMap<ExecutionId, SessionPlan>,
    operations: BTreeMap<u64, OperationState>,
    effect_operations: BTreeMap<EffectInstanceId, u64>,
    effect_origins: BTreeMap<EffectInstanceId, String>,
    /// A cue belongs to its execution and narrative call frame, not to the
    /// library implementing `say` or a shared dialogue helper.
    dialogue_voice_cues: BTreeMap<ExecutionId, (Option<usize>, DialogueVoiceCue)>,
    execution: ExecutionRuntime,
    host: StoryNativeHost,
    restored_events: VecDeque<StoryRuntimeEvent>,
    pending: VecDeque<(
        ExecutionId,
        StoryRuntimeEvent,
        Option<crate::stage_inspect::StageProvenance>,
    )>,
    effect_provenance: BTreeMap<EffectInstanceId, crate::stage_inspect::StageProvenance>,
    last_event_provenance: Option<crate::stage_inspect::StageProvenance>,
    paused_line_barrier: Option<(String, usize)>,
    paused_barrier_reached: bool,
    deferred_main_event: Option<ExecutionEvent>,
    active_task_effects: BTreeMap<ExecutionId, BTreeMap<EffectInstanceId, StoryEffect>>,
    next_effect_instance: u64,
    effect_routes: BTreeMap<EffectInstanceId, (ExecutionId, Option<ScriptRequestId>)>,
    task_requests: BTreeMap<ScriptRequestId, EffectInstanceId>,
    deferred_task_completions: BTreeMap<ExecutionId, Value>,
    completed_groups: std::collections::BTreeSet<ExecutionId>,
    task_waiters: BTreeMap<ExecutionId, Vec<ExecutionId>>,
    choices: Vec<ChoiceFrame>,
    boundary: Option<PendingBoundary>,
    // Transient, request-owned decoded data; never part of a saved execution.
    prepared_ui_reply: Option<PreparedUiReply>,
    navigation: Option<PendingNavigation>,
    // Shared by every VM/plan in one host step; zero outside that call.
    instruction_allowance: u32,
    // Completed/cancelled operation and group records accumulated since last sweep.
    prunable_entries: usize,
}

struct PreparedUiReply {
    request: ScriptRequestId,
    payload: crate::script::ui::UiPayload,
    value: Value,
}

fn default_main_execution() -> ExecutionId {
    ExecutionId::MAIN
}

/// A terminal native call remains suspended until the destination is ready.
/// Retrying re-emits the request, never re-executes the call or returns from Never.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct PendingNavigation {
    request: crate::script::navigation::NavigationRequest,
    #[serde(default = "default_main_execution")]
    execution: ExecutionId,
    failed: bool,
    retry: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct ChoiceOption {
    label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text: Option<hiraku_text::template::LocalizableText>,
    enabled: bool,
    parameters: Option<crate::state::StoredValue>,
    body: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct ChoiceFrame {
    caller: ExecutionId,
    state: ChoiceBuildState,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct PendingChoiceOption {
    label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text: Option<hiraku_text::template::LocalizableText>,
    enabled: bool,
    parameters: Option<crate::state::StoredValue>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
enum ChoiceBuildState {
    Collecting {
        builder_task: ExecutionId,
        prompt: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prompt_text: Option<hiraku_text::template::LocalizableText>,
        #[serde(default)]
        prompt_set: bool,
        options: Vec<ChoiceOption>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        pending_options: BTreeMap<u64, PendingChoiceOption>,
        #[serde(default)]
        next_pending_option: u64,
    },
    AwaitingSelection {
        prompt: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prompt_text: Option<hiraku_text::template::LocalizableText>,
        options: Vec<ChoiceOption>,
    },
    RunningBranch {
        task: ExecutionId,
        selected: usize,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum StoryRuntimeEvent {
    RandomInt {
        min: i64,
        max: i64,
    },
    Effect(StoryEffect),
    Wait(StoryWait),
    OpenUi {
        target: UiTarget,
        origin: Option<String>,
        arguments: Vec<crate::script::ui::UiPayload>,
    },
    Choice {
        prompt: String,
        options: Vec<String>,
        enabled: Vec<bool>,
        parameters: Vec<Option<crate::state::StoredValue>>,
    },
    TaskEffect {
        task: ExecutionId,
        instance: EffectInstanceId,
        effect: StoryEffect,
    },
    Completed(Value),
    CancelEffect {
        instance: EffectInstanceId,
        #[serde(skip)]
        request: Option<ScriptRequestId>,
        effect: StoryEffect,
    },
}

fn is_empty_heap(heap: &hiraku_script::ObjectHeap) -> bool {
    *heap == hiraku_script::ObjectHeap::default()
}

/// Durable entry-time session state captured after navigation commits and before
/// the destination script executes its first instruction. Contains no VM frames,
/// active plans, or pending continuations.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct StoryEntrySnapshot {
    pub(crate) globals: hiraku_script::EntryGlobals,
    #[serde(default, skip_serializing_if = "is_empty_heap")]
    pub(crate) objects: hiraku_script::ObjectHeap,
    pub(crate) host: StoryNativeHostSnapshot,
    operations: BTreeMap<u64, OperationState>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    completed_groups: std::collections::BTreeSet<ExecutionId>,
    next_execution: u64,
    next_effect_instance: EffectInstanceId,
    preload_calls: bool,
    #[serde(default)]
    event_count: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoryRuntimeSnapshot {
    #[serde(default)]
    event_count: u64,
    preload_calls: bool,
    plans: BTreeMap<ExecutionId, SessionPlan>,
    operations: BTreeMap<u64, OperationState>,
    effect_operations: BTreeMap<EffectInstanceId, u64>,
    effect_origins: BTreeMap<EffectInstanceId, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    dialogue_voice_cues: BTreeMap<ExecutionId, (Option<usize>, DialogueVoiceCue)>,
    execution: ExecutionRuntimeSnapshot,
    host: StoryNativeHostSnapshot,
    active_task_effects: BTreeMap<ExecutionId, BTreeMap<EffectInstanceId, StoryEffect>>,
    next_effect_instance: u64,
    deferred_task_completions: BTreeMap<ExecutionId, Value>,
    #[serde(default)]
    completed_groups: std::collections::BTreeSet<ExecutionId>,
    task_waiters: BTreeMap<ExecutionId, Vec<ExecutionId>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    choices: Vec<ChoiceFrame>,
    boundary: Option<PendingBoundary>,
    navigation: Option<PendingNavigation>,
    #[serde(default)]
    committed_storage_save: Option<EffectInstanceId>,
}

impl StoryRuntimeSnapshot {
    pub(crate) fn matches_program(&self, candidate: &crate::script::story::StoryProgram) -> bool {
        match candidate {
            crate::script::story::StoryProgram::Project { program, entry } => self.execution.matches_program(program, *entry),
            crate::script::story::StoryProgram::Single(_) => false,
        }
    }

    pub(crate) fn visit_heaps(&mut self, visitor: &mut impl FnMut(&mut hiraku_script::ObjectHeap)) {
        self.execution.visit_heaps(visitor);
    }
    pub(crate) fn admit_resources(&self) -> Result<(), hiraku_script::VmError> {
        self.execution.admit_resources()
    }

    /// Reclaims unreachable completed operations, their host type metadata, and
    /// finished task-group records directly on a snapshot (for example when
    /// loading or re-encoding legacy saves). `host.next_operation` stays untouched.
    pub(crate) fn prune_completed_state(&mut self) {
        if self.operations.is_empty()
            && self.completed_groups.is_empty()
            && self.host.operation_kinds.is_empty()
        {
            return;
        }
        let (live_ops, live_tasks) = compute_live_ops_and_tasks(
            &self.operations,
            &self.effect_operations,
            &self.plans,
            &self.task_waiters,
            &self.choices,
            &self.deferred_task_completions,
            None,
            self.host.host_operation_roots(),
            self.host.host_value_roots(),
            |id| self.host.operation_kind(id),
            |roots, handles, tasks| {
                self.execution
                    .collect_live_handles_and_tasks(roots, handles, tasks);
            },
            |roots, handles, tasks| {
                self.execution
                    .collect_value_handles_and_tasks(roots, handles, tasks);
            },
        );
        self.operations.retain(|id, _| live_ops.contains(id));
        self.host.retain_operations(&live_ops);
        self.completed_groups.retain(|task| live_tasks.contains(task));
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_live_ops_and_tasks<'a>(
    operations: &'a BTreeMap<u64, OperationState>,
    effect_operations: &BTreeMap<EffectInstanceId, u64>,
    plans: &'a BTreeMap<ExecutionId, SessionPlan>,
    task_waiters: &BTreeMap<ExecutionId, Vec<ExecutionId>>,
    choices: &'a [ChoiceFrame],
    deferred_task_completions: &'a BTreeMap<ExecutionId, Value>,
    pending: Option<
        &'a VecDeque<(
            ExecutionId,
            StoryRuntimeEvent,
            Option<crate::stage_inspect::StageProvenance>,
        )>,
    >,
    host_op_roots: impl IntoIterator<Item = u64>,
    host_val_roots: impl IntoIterator<Item = &'a Value>,
    operation_kind: impl Fn(u64) -> Option<u32>,
    collect_initial: impl FnOnce(
        Vec<&'a Value>,
        &mut std::collections::BTreeSet<(u64, u32)>,
        &mut std::collections::BTreeSet<ExecutionId>,
    ),
    mut collect_extra: impl FnMut(
        Vec<&'a Value>,
        &mut std::collections::BTreeSet<(u64, u32)>,
        &mut std::collections::BTreeSet<ExecutionId>,
    ),
) -> (
    std::collections::BTreeSet<u64>,
    std::collections::BTreeSet<ExecutionId>,
) {
    let mut live_ops = std::collections::BTreeSet::<u64>::new();
    let mut live_tasks = std::collections::BTreeSet::<ExecutionId>::new();

    for (&id, state) in operations {
        if !state.effects.is_empty() || !state.waiters.is_empty() {
            live_ops.insert(id);
        }
    }
    live_ops.extend(effect_operations.values().copied());
    live_ops.extend(host_op_roots);
    for plan in plans.values() {
        if let Some(op) = plan.waiting_on {
            live_ops.insert(op);
        }
        for (_, _, dep) in &plan.batches {
            if let Some(op) = dep {
                live_ops.insert(*op);
            }
        }
        if let Some(task) = plan.waiting_on_task {
            live_tasks.insert(task);
        }
        live_tasks.extend(plan.child_tasks.iter().copied());
    }
    live_tasks.extend(task_waiters.keys().copied());
    for frame in choices {
        match &frame.state {
            ChoiceBuildState::Collecting { builder_task, .. } => {
                live_tasks.insert(*builder_task);
            }
            ChoiceBuildState::RunningBranch { task, .. } => {
                live_tasks.insert(*task);
            }
            ChoiceBuildState::AwaitingSelection { .. } => {}
        }
    }

    let mut host_values: Vec<&'a Value> = deferred_task_completions.values().collect();
    host_values.extend(host_val_roots);
    for frame in choices {
        if let ChoiceBuildState::Collecting { options, .. }
        | ChoiceBuildState::AwaitingSelection { options, .. } = &frame.state
        {
            host_values.extend(options.iter().map(|option| &option.body));
        }
    }
    for plan in plans.values() {
        if let Some(spawn) = &plan.pending_spawn {
            host_values.push(&spawn.closure);
        }
    }
    if let Some(pending) = pending {
        for (_, event, _) in pending {
            if let StoryRuntimeEvent::Completed(value) = event {
                host_values.push(value);
            }
        }
    }
    for &op in &live_ops {
        if let Some(state) = operations.get(&op)
            && state.result != Value::Unit
        {
            host_values.push(&state.result);
        }
    }

    let mut live_handles = std::collections::BTreeSet::<(u64, u32)>::new();
    collect_initial(host_values, &mut live_handles, &mut live_tasks);

    loop {
        let mut newly_live = Vec::new();
        for &(id, kind) in &live_handles {
            if operations.contains_key(&id)
                && operation_kind(id) == Some(kind)
                && live_ops.insert(id)
            {
                newly_live.push(id);
            }
        }
        if newly_live.is_empty() {
            break;
        }
        let extra_values: Vec<&'a Value> = newly_live
            .iter()
            .filter_map(|id| operations.get(id))
            .filter(|state| state.result != Value::Unit)
            .map(|state| &state.result)
            .collect();
        if extra_values.is_empty() {
            break;
        }
        collect_extra(extra_values, &mut live_handles, &mut live_tasks);
    }

    (live_ops, live_tasks)
}

impl StoryRuntime {
    pub(crate) fn take_text_records(&mut self) -> Vec<crate::script::text::RecordedText> {
        self.execution.take_text_records()
    }

    pub(crate) fn active_choice_model(
        &self,
        localization: &crate::localization::Localization,
    ) -> Option<crate::state::StoredValue> {
        let ChoiceBuildState::AwaitingSelection {
            prompt,
            prompt_text,
            options,
        } = &self.choices.last()?.state
        else {
            return None;
        };
        let render = |text: Option<&hiraku_text::template::LocalizableText>, fallback: &str| {
            text.and_then(|record| crate::script::text::render_text(record, localization).ok())
                .unwrap_or_else(|| fallback.to_owned())
        };
        Some(crate::state::StoredValue::Map(BTreeMap::from([
            (
                "parameters".into(),
                crate::state::StoredValue::Map(
                    options
                        .iter()
                        .enumerate()
                        .filter_map(|(index, option)| {
                            option
                                .parameters
                                .clone()
                                .map(|value| (index.to_string(), value))
                        })
                        .collect(),
                ),
            ),
            (
                "enabled".into(),
                crate::state::StoredValue::Array(
                    options
                        .iter()
                        .map(|option| crate::state::StoredValue::Bool(option.enabled))
                        .collect(),
                ),
            ),
            (
                "prompt".into(),
                crate::state::StoredValue::String(render(prompt_text.as_ref(), prompt)),
            ),
            (
                "options".into(),
                crate::state::StoredValue::Array(
                    options
                        .iter()
                        .map(|option| {
                            crate::state::StoredValue::String(render(
                                option.text.as_ref(),
                                &option.label,
                            ))
                        })
                        .collect(),
                ),
            ),
        ])))
    }



    pub(crate) fn set_screen_effects(&mut self, enabled: bool) {
        self.host.context.suppress_screen_effects = !enabled;
    }

    pub(crate) fn set_localization(&mut self, localization: crate::localization::Localization) {
        self.host.set_localization(localization);
    }

    pub(crate) fn synchronize_input_mode(&mut self, mode: &crate::input::policy::InputMode) {
        self.host.synchronize_input(mode);
    }

    pub(crate) fn initialize_input_mode(&mut self, mode: &crate::input::policy::InputMode) {
        self.host.initialize_input(mode);
    }

    pub(crate) fn acknowledge_input_mode(&mut self, mode: &crate::input::policy::InputMode) {
        self.host.acknowledge_input(mode);
    }

    pub(crate) fn synchronize_ui_roles(&mut self, registry: &BTreeMap<String, String>) {
        self.host.synchronize_ui_roles(registry);
    }

    pub(crate) fn take_scope_restorations(&mut self) -> impl Iterator<Item = StoryEffect> + use<> {
        self.host.drain_submissions().map(|submission| match submission {
            NativeSubmission::Effect(effect) => effect,
            _ => unreachable!("only scope restoration effects may remain after cancellation"),
        })
    }

    pub(crate) fn has_pending_host_commands(&self) -> bool {
        self.host.has_pending_commands()
    }


    fn cancel_execution(&mut self, execution: ExecutionId) -> bool {
        self.dialogue_voice_cues.remove(&execution);
        self.host.cancel_scopes(Some(execution));
        self.cancel_native_io(Some(execution));
        self.execution.cancel_child(execution)
    }

    pub(crate) fn take_native_trace(&mut self) -> (Vec<(crate::script::replay::ReplayPoint, crate::state::StoredValue)>, bool) {
        (
            std::mem::take(&mut self.native_trace),
            std::mem::take(&mut self.unrecordable_input),
        )
    }

    pub(crate) fn replay_inputs(&mut self, inputs: Vec<(crate::script::replay::ReplayPoint, crate::state::StoredValue)>) {
        self.native_replay = Some(inputs.into());
    }

    pub(crate) fn finish_replay(&mut self) {
        self.native_replay = None;
    }



    pub(crate) fn has_executions(&self) -> bool {
        self.execution.has_executions() || !self.plans.is_empty()
            || self.operations.values().any(|state| !state.effects.is_empty())
    }

    pub(crate) fn has_interactive_boundary(&self) -> bool {
        matches!(
            self.boundary.as_ref().map(|b| &b.kind),
            Some(BoundaryKind::OpenUi { .. } | BoundaryKind::Choice | BoundaryKind::Wait(_))
        )
    }

    pub(crate) fn has_pending_async_or_step(&self) -> bool {
        if self.has_pending_native_io()
            || self.navigation_pending()
            || !self.pending.is_empty()
            || !self.restored_events.is_empty()
            || self.has_pending_host_commands()
            || matches!(
                self.boundary.as_ref().map(|b| &b.kind),
                Some(BoundaryKind::RandomInt { .. })
            )
            || self.active_task_effects.values().any(|effects| {
                effects.values().any(|effect| {
                    matches!(
                        effect,
                        StoryEffect::Composition(_) | StoryEffect::WaitPictureReady(_)
                    )
                })
            })
        {
            return true;
        }
        if !self.has_executions() || self.paused_barrier_reached || self.has_interactive_boundary() {
            return false;
        }
        !self.execution.is_paused(ExecutionId::MAIN)
            && !self.execution.is_waiting_for_host(ExecutionId::MAIN)
    }
    pub(crate) fn resource_positions(&self) -> Vec<(String, usize)> {
        self.execution.resource_positions()
    }
    pub(crate) fn program_for_path(&self, path: &str) -> Option<crate::script::story::StoryProgram> {
        self.execution.program_for_path(path)
    }
    pub(crate) fn library_paths(&self) -> Vec<String> {
        self.execution.library_paths()
    }

    pub(crate) fn effect_origin(&self, instance: EffectInstanceId) -> Option<&str> {
        self.effect_origins.get(&instance).map(String::as_str)
    }

    pub(super) fn is_choice_branch(&self, task: ExecutionId) -> bool {
        self.choices.iter().any(|frame| {
            matches!(frame.state, ChoiceBuildState::RunningBranch { task: branch, .. } if branch == task)
        })
    }

    pub(super) fn is_active_choice_branch(&self, task: ExecutionId) -> bool {
        self.choices.last().is_some_and(|frame| {
            matches!(frame.state, ChoiceBuildState::RunningBranch { task: branch, .. } if branch == task)
        })
    }

    pub(crate) fn entry_path(&self) -> Option<&str> { self.execution.entry_path() }
    pub(crate) fn current_script(&self) -> Option<&str> {
        for frame in self.choices.iter().rev() {
            if let ChoiceBuildState::RunningBranch { task, .. } = frame.state
                && let Some(path) = self.execution.script_for_execution(task)
            {
                return Some(path);
            }
        }
        self.execution.current_script()
    }
    pub(crate) fn current_line(&self) -> Option<usize> {
        for frame in self.choices.iter().rev() {
            if let ChoiceBuildState::RunningBranch { task, .. } = frame.state
                && let Some(line) = self.execution.current_source_line_for_execution(task)
            {
                return Some(line);
            }
        }
        self.execution
            .current_source_line_for_execution(ExecutionId::MAIN)
    }
    pub(crate) fn has_active_calls(&self) -> bool { self.execution.has_active_calls() }
    #[cfg(test)]
    pub(crate) fn call_paths(&self) -> Vec<String> { self.execution.call_paths() }
    pub(crate) fn entry_program(&self) -> crate::script::story::StoryProgram { self.execution.entry_program() }
    pub(crate) fn enter_call(&mut self, path: &str) -> Result<(), StoryRuntimeError> {
        let target = self
            .navigation
            .as_ref()
            .map_or(ExecutionId::MAIN, |nav| nav.execution);
        self.execution.enter_call_on(target, path)?;
        self.navigation = None;
        Ok(())
    }
    pub(crate) fn new(bytecode: impl Into<crate::script::story::StoryProgram>) -> Result<Self, StoryRuntimeError> {
        Self::new_with_modules(
            bytecode,
            &crate::script::custom_modules::CustomNativeModules::default(),
        )
    }

    pub(crate) fn new_with_modules(
        bytecode: impl Into<crate::script::story::StoryProgram>,
        modules: &crate::script::custom_modules::CustomNativeModules,
    ) -> Result<Self, StoryRuntimeError> {
        let execution = ExecutionRuntime::new_with_modules(bytecode, modules)?;
        let mut host = StoryNativeHost::with_modules(modules);
        host.set_symbols(execution.canonical_symbols().clone());
        host.set_program(execution.linked_program().clone());
        Ok(Self {
            event_count: 0,
            native_trace: Vec::new(),
            native_replay: None,
            native_io: NativeIo::default(),
            unrecordable_input: false,
            preload_calls: true,
            plans: BTreeMap::new(),
            operations: BTreeMap::new(),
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
            next_effect_instance: 0,
            effect_routes: BTreeMap::new(),
            task_requests: BTreeMap::new(),
            deferred_task_completions: BTreeMap::new(),
            completed_groups: Default::default(),
            task_waiters: BTreeMap::new(),
            choices: Vec::new(),
            boundary: None,
            prepared_ui_reply: None,
            navigation: None,
            instruction_allowance: 0,
            prunable_entries: 0,
        })
    }

    pub(crate) fn set_canvas_size(&mut self, size: [f32; 2]) {
        self.host.set_canvas_size(size);
    }

    pub(crate) fn canvas_size(&self) -> [f32; 2] {
        self.host.canvas_size()
    }

    pub(crate) fn custom_modules(&self) -> &crate::script::custom_modules::CustomNativeModules {
        self.host.custom_modules()
    }

    pub(crate) fn transfer_globals(&mut self, previous: &Self) -> Result<(), StoryRuntimeError> {
        Ok(self.execution.transfer_globals(&previous.execution)?)
    }

    /// Prepare without detaching the source: failed navigation leaves its
    /// callers, globals, native handles and pending waits intact.
    pub(crate) fn prepare_navigation(
        program: crate::script::story::StoryProgram,
        previous: Option<&Self>,
        request: &crate::script::navigation::NavigationRequest,
        settings: &crate::storage::UserSettings,
    ) -> Result<Self, StoryRuntimeError> {
        let mut next = match previous {
            Some(previous) => Self::new_with_modules(program, previous.custom_modules())?,
            None => Self::new(program)?,
        };
        if let Some(previous) = previous {
            next.set_canvas_size(previous.canvas_size());
        }
        next.preload_calls = request.should_preload(previous);
        if request.reset != crate::script::navigation::NavigationReset::Session && let Some(previous) = previous {
            next.transfer_globals(previous)?;
        }
        next.set_globals(super::capabilities::engine_globals(settings))?;
        Ok(next)
    }

    pub(crate) fn encode_ui_payload(&self, value: &Value) -> Result<crate::script::ui::UiPayload, String> {
        self.execution.encode_ui_payload(value)
    }

    pub(crate) fn decode_ui_payload(&self, value: &crate::script::ui::UiPayload) -> Result<Value, String> {
        self.execution.decode_ui_payload(value)
    }

    pub(crate) fn set_globals(
        &mut self,
        globals: BTreeMap<String, Value>,
    ) -> Result<(), StoryRuntimeError> {
        Ok(self.execution.set_globals(globals)?)
    }

    pub(crate) fn globals_revision(&self) -> hiraku_script::GlobalRevision {
        self.execution.globals_revision()
    }

    pub(crate) fn export_global(&self, name: &str) -> Result<Option<Value>, StoryRuntimeError> {
        Ok(self.execution.export_global(name)?)
    }

    pub(crate) fn export_globals(&self) -> Result<BTreeMap<String, Value>, StoryRuntimeError> {
        Ok(self.execution.export_globals()?)
    }

    pub(crate) fn voice_playback_mode(&self, task: ExecutionId) -> crate::script::story::VoicePlaybackMode {
        if self.plans.contains_key(&task) {
            return crate::script::story::VoicePlaybackMode::Concurrent;
        }
        crate::script::story::VoicePlaybackMode::Exclusive
    }

    pub(crate) fn clear_dialogue_buffer(&mut self) {
        self.host.context.dialogue.speaker = None;
        self.host.context.dialogue.buffer = None;
    }


    pub(crate) fn advance_time(&mut self, delta: std::time::Duration) -> bool {
        self.host.advance_time(delta)
    }

    pub(crate) fn named_countdowns(&self) -> BTreeMap<String, std::time::Duration> {
        self.host.named_countdowns()
    }

    pub(crate) fn enqueue_event(&mut self, event: StoryRuntimeEvent) {
        self.restored_events.push_back(event);
    }

    /// The next reissued checkpoint task, if any, before ingress steps the VM.
    pub(crate) fn restored_effect_instance(&self) -> Option<EffectInstanceId> {
        match self.restored_events.front()? {
            StoryRuntimeEvent::TaskEffect { instance, .. } => Some(*instance),
            _ => None,
        }
    }

    /// After stepping a restored show, the remaining reissues are ordered by
    /// original effect instance. A later hide can already have reached its
    /// visual endpoint even if its VM completion receipt had not arrived.
    pub(crate) fn restoring_later_hide(&self, actor: &str) -> bool {
        self.restored_events.iter().any(|event| matches!(event,
            StoryRuntimeEvent::TaskEffect { effect: StoryEffect::HideCharacter { actor_id, .. }, .. }
                if actor_id.as_deref().is_none_or(|id| id == actor)))
    }

    pub(crate) fn has_active_overlay_mount(&self, key: &str) -> bool {
        self.active_task_effects.values().any(|effects| effects.values().any(|effect|
            matches!(effect, StoryEffect::MountUiOverlay { name, .. } if name == key)))
    }

    pub(crate) fn has_active_printer_hide(&self) -> bool {
        self.active_task_effects.values().any(|effects|
            effects.values().any(|effect| matches!(effect, StoryEffect::HidePrinter { .. })))
    }

    pub(crate) fn mounted_ui_exists(&self, key: &str) -> bool {
        self.host.mounted_ui_exists(key)
    }

    pub(crate) fn preserve_operation_counter(&mut self, previous: &Self) {
        self.host.preserve_operation_counter(&previous.host);
    }

    pub(crate) fn inherit_reset_identities(&mut self, previous: &Self) {
        self.preserve_operation_counter(previous);
        self.host.reset_mounted_ui();
    }

    pub(crate) fn prepend_effects(&mut self, effects: Vec<StoryEffect>) {
        for effect in effects.into_iter().rev() {
            self.restored_events
                .push_front(StoryRuntimeEvent::Effect(effect));
        }
    }
















    pub(crate) fn last_event_provenance(&self) -> Option<crate::stage_inspect::StageProvenance> {
        self.last_event_provenance.clone()
    }

    pub(crate) fn sync_paused_line_barrier(&mut self, barrier: Option<(&str, usize)>) {
        match barrier {
            Some((script, line)) => {
                if self
                    .paused_line_barrier
                    .as_ref()
                    .is_none_or(|(s, l)| s != script || *l != line)
                {
                    self.paused_line_barrier = Some((script.to_owned(), line));
                    self.paused_barrier_reached = false;
                }
            }
            None => {
                self.paused_line_barrier = None;
                self.paused_barrier_reached = false;
            }
        }
    }

    pub(crate) fn paused_barrier_reached(&self) -> bool {
        self.paused_barrier_reached
    }

    pub(crate) fn has_paused_line_barrier(&self) -> bool {
        self.paused_line_barrier.is_some()
    }

    pub(crate) fn cancel_pending_work(&mut self) -> Result<(), StoryRuntimeError> {
        self.cancel_native_io(None);
        self.boundary = None;
        self.prepared_ui_reply = None;
        self.navigation = None;
        self.pending.clear();
        self.effect_provenance.clear();
        self.last_event_provenance = None;
        self.paused_line_barrier = None;
        self.paused_barrier_reached = false;
        self.deferred_main_event = None;
        self.restored_events.clear();
        self.active_task_effects.clear();
        self.operations.clear();
        self.effect_operations.clear();
        self.effect_origins.clear();
        self.effect_routes.clear();
        self.task_requests.clear();
        self.plans.clear();
        self.deferred_task_completions.clear();
        self.completed_groups.clear();
        self.task_waiters.clear();
        self.choices.clear();
        self.host.drain_submissions();
        self.host.cancel_scopes(None);
        self.host.reset_mounted_ui();
        self.host.retain_operations(&std::collections::BTreeSet::new());
        self.prunable_entries = 0;
        self.execution.cancel_pending_work();
        Ok(())
    }

    pub(super) fn maybe_prune_completed_state(&mut self) {
        if self.prunable_entries >= PRUNE_THRESHOLD
            || (self.prunable_entries > 0
                && self.boundary.is_some()
                && self.at_snapshot_boundary())
        {
            self.prune_completed_state();
        }
    }

    /// Reclaims completed operations, their host type metadata, and finished
    /// task-group records that are no longer referenced by any active effect,
    /// plan, mounted UI, pending builder, or live VM value. `next_operation`
    /// remains strictly monotonic so retired IDs are never reused.
    pub(crate) fn prune_completed_state(&mut self) {
        self.prunable_entries = 0;
        if self.operations.is_empty()
            && self.completed_groups.is_empty()
            && self.host.context.operation_kinds.is_empty()
        {
            return;
        }
        let (live_ops, live_tasks) = compute_live_ops_and_tasks(
            &self.operations,
            &self.effect_operations,
            &self.plans,
            &self.task_waiters,
            &self.choices,
            &self.deferred_task_completions,
            Some(&self.pending),
            self.host.host_operation_roots(),
            self.host.host_value_roots(),
            |id| self.host.operation_kind(id),
            |roots, handles, tasks| {
                self.execution
                    .collect_live_handles_and_tasks(roots, handles, tasks);
            },
            |roots, handles, tasks| {
                self.execution
                    .collect_value_handles_and_tasks(roots, handles, tasks);
            },
        );
        self.operations.retain(|id, _| live_ops.contains(id));
        self.host.retain_operations(&live_ops);
        self.completed_groups.retain(|task| live_tasks.contains(task));
    }








    fn plan_is_stale(&self, plan: &SessionPlan) -> bool {
        plan.mode == PlanMode::Sequence
            && (plan.motion_revisions.iter().any(|(actor_id, &revision)| {
                !self.host.actor_motion_is_current(actor_id, revision)
            }) || plan.clip_motion_revisions.iter().any(|(actor_id, &revision)| {
                !self.host.actor_clip_motion_is_current(actor_id, revision)
            }) || plan.placement_revisions.iter().any(|(actor_id, &revision)| {
                !self.host.actor_placement_is_current(actor_id, revision)
            }))
    }

    pub(super) fn cancel_sequence_plan(
        &mut self,
        task: ExecutionId,
    ) -> Result<(), StoryRuntimeError> {
        self.cancel_execution(task);
        let Some(plan) = self.plans.remove(&task) else {
            return Ok(());
        };
        for child in plan.child_tasks {
            if self.plans.contains_key(&child) {
                self.cancel_sequence_plan(child)?;
            }
        }
        let mut operations = std::collections::BTreeSet::new();
        for (events, _, _) in plan.batches {
            for event in events {
                if let StoryRuntimeEvent::TaskEffect { instance, .. } = event {
                    if let Some(&operation) = self.effect_operations.get(&instance) {
                        operations.insert(operation);
                    } else {
                        self.effect_origins.remove(&instance);
                    }
                }
            }
        }
        let mut standalone = Vec::new();
        if let Some(active) = self.active_task_effects.get(&task) {
            for &instance in active.keys() {
                if let Some(&operation) = self.effect_operations.get(&instance) {
                    operations.insert(operation);
                } else {
                    standalone.push(instance);
                }
            }
        }
        self.deferred_task_completions.insert(task, Value::Unit);
        for operation in operations {
            self.cancel_operation(operation)?;
        }
        for instance in standalone {
            self.effect_origins.remove(&instance);
            self.effect_provenance.remove(&instance);
            self.pending.retain(|(_, event, _)| {
                !matches!(
                    event,
                    StoryRuntimeEvent::TaskEffect { instance: pending, .. } if *pending == instance
                )
            });
            if let Some((owner, request)) = self.effect_routes.remove(&instance) {
                if let Some(request) = request {
                    self.task_requests.remove(&request);
                }
                if let Some(effects) = self.active_task_effects.get_mut(&owner)
                    && let Some(effect) = effects.remove(&instance)
                {
                    self.host.finish_ui_effect(&effect, true);
                    self.pending.push_back((
                        owner,
                        StoryRuntimeEvent::CancelEffect {
                            instance,
                            request,
                            effect,
                        },
                        None,
                    ));
                    if effects.is_empty() {
                        self.active_task_effects.remove(&owner);
                    }
                }
            }
        }
        if !self.active_task_effects.contains_key(&task) {
            self.finish_task_effects(task)?;
        }
        Ok(())
    }

    pub(super) fn cancel_stale_sequences(
        &mut self,
        exclude: ExecutionId,
    ) -> Result<(), StoryRuntimeError> {
        let stale: Vec<_> = self
            .plans
            .iter()
            .filter_map(|(&task, plan)| (task != exclude && self.plan_is_stale(plan)).then_some(task))
            .collect();
        for task in stale {
            self.cancel_sequence_plan(task)?;
        }
        Ok(())
    }

    /// Complete precisely one dispatch; equality of effect payloads is irrelevant.
    pub(crate) fn complete_task_effect(
        &mut self,
        instance: EffectInstanceId,
    ) -> Result<(), StoryRuntimeError> {
        let (task, request) = *self.effect_routes.get(&instance)
            .ok_or(StoryRuntimeError::UnknownEffectInstance(instance))?;
        let effects = self.active_task_effects.get_mut(&task)
            .ok_or(StoryRuntimeError::UnknownEffectInstance(instance))?;
        let completed = effects.remove(&instance)
            .ok_or(StoryRuntimeError::UnknownEffectInstance(instance))?;
        self.host.finish_ui_effect(&completed, false);
        let effects_empty = effects.is_empty();
        if effects_empty { self.active_task_effects.remove(&task); }
        self.effect_routes.remove(&instance);
        self.effect_origins.remove(&instance);
        self.effect_provenance.remove(&instance);
        if let Some(request) = request {
            self.task_requests.remove(&request);
        }
        if let Some(operation) = self.effect_operations.remove(&instance) {
            let state = self.operations.get_mut(&operation)
                .ok_or(StoryRuntimeError::InvalidSnapshot("effect has no operation"))?;
            state.effects.remove(&instance);
            if state.effects.is_empty() {
                let result = state.result.clone();
                for waiter in std::mem::take(&mut state.waiters) {
                    self.execution.resume(waiter, result.clone())?;
                }
                self.prunable_entries = self.prunable_entries.saturating_add(1);
            }
        }
        // Replacing or hiding an actor cancels any stale sequence targeting it,
        // not only its current tween.
        let stale = self.plans.get(&task).is_some_and(|plan| {
            self.plan_is_stale(plan)
                || (plan.mode == PlanMode::Sequence
                    && (matches!(
                        &completed,
                        StoryEffect::ActorMotion { actor_id, revision, .. }
                            if !self.host.actor_motion_is_current(
                                actor_id,
                                plan.motion_revision(actor_id).unwrap_or(*revision),
                            )
                    ) || matches!(
                        &completed,
                        StoryEffect::ActorClipMotion { actor_id, revision, .. }
                            if !self.host.actor_clip_motion_is_current(
                                actor_id,
                                plan.clip_motion_revision(actor_id).unwrap_or(*revision),
                            )
                    )))
        });
        if stale {
            self.cancel_sequence_plan(task)?;
        }
        if effects_empty { self.finish_task_effects(task)?; }
        self.maybe_prune_completed_state();
        Ok(())
    }


    fn finish_task_effects(&mut self, task: ExecutionId) -> Result<(), StoryRuntimeError> {
        if self.plans.contains_key(&task) {
            return Ok(());
        }
        if let Some(value) = self.deferred_task_completions.remove(&task) {
            // An interactive choice branch may finish its bytecode before its
            // last sound/animation completes. Route that completion through
            // the same policy as an immediate VM completion, including choice
            // continuation and option collection.
            if let Some(event) = self.handle_task_event(ExecutionEvent::Completed {
                execution: task,
                value,
            })? {
                self.pending.push_back((task, event, None));
            }
        }
        Ok(())
    }













    fn await_task(&mut self, execution: ExecutionId, task: ExecutionId) -> Result<(), StoryRuntimeError> {
        if self.completed_groups.contains(&task) {
            self.execution.resume(execution, Value::Unit)?;
        } else if self.plans.contains_key(&task) || self.execution.mode(task).is_some() {
            self.task_waiters.entry(task).or_default().push(execution);
        } else {
            return Err(StoryRuntimeError::UnknownTask(task));
        }
        Ok(())
    }

    fn complete_group(&mut self, task: ExecutionId, value: Value) -> Result<(), StoryRuntimeError> {
        self.completed_groups.insert(task);
        self.prunable_entries = self.prunable_entries.saturating_add(1);
        if let Some(waiters) = self.task_waiters.remove(&task) {
            for waiter in waiters { self.execution.resume(waiter, value.clone())?; }
        }
        Ok(())
    }

    fn await_operation(&mut self, execution: ExecutionId, operation: u64) -> Result<(), StoryRuntimeError> {
        self.dialogue_voice_cues.remove(&execution);
        let state = self.operations.get_mut(&operation).ok_or(StoryRuntimeError::UnknownOperation(operation))?;
        if state.cancelled && state.result != Value::Unit {
            return Err(StoryRuntimeError::OperationCancelled(operation));
        }
        if state.effects.is_empty() {
            self.execution.resume(execution, state.result.clone())?;
        } else if !state.waiters.contains(&execution) {
            state.waiters.push(execution);
        }
        Ok(())
    }

    fn cancel_operation(&mut self, operation: u64) -> Result<(), StoryRuntimeError> {
        let state = self.operations.get_mut(&operation).ok_or(StoryRuntimeError::UnknownOperation(operation))?;
        if state.cancelled || state.effects.is_empty() { return Ok(()); }
        state.cancelled = true;
        self.host.cancel_mounted_operation(operation);
        let instances = std::mem::take(&mut state.effects);
        let result = state.result.clone();
        let waiters = if state.result == Value::Unit { std::mem::take(&mut state.waiters) } else { Vec::new() };
        for instance in instances {
            self.effect_operations.remove(&instance);
            self.effect_origins.remove(&instance);
            self.effect_provenance.remove(&instance);
            for plan in self.plans.values_mut() {
                for (events, _, _) in &mut plan.batches {
                    events.retain(|event| !matches!(event,
                        StoryRuntimeEvent::TaskEffect { instance: pending, .. } if *pending == instance));
                }
            }
            self.pending.retain(|(_, event, _)| !matches!(event,
                StoryRuntimeEvent::TaskEffect { instance: pending, .. } if *pending == instance));
            if let Some((task, request)) = self.effect_routes.remove(&instance) {
                if let Some(request) = request { self.task_requests.remove(&request); }
                if let Some(effects) = self.active_task_effects.get_mut(&task)
                    && let Some(effect) = effects.remove(&instance) {
                    self.host.finish_ui_effect(&effect, true);
                    self.pending.push_back((task, StoryRuntimeEvent::CancelEffect { instance, request, effect }, None));
                    if effects.is_empty() {
                        self.active_task_effects.remove(&task);
                        self.finish_task_effects(task)?;
                    }
                }
            }
        }
        for waiter in waiters { self.execution.resume(waiter, result.clone())?; }
        self.prunable_entries = self.prunable_entries.saturating_add(1);
        Ok(())
    }




}

fn animation_effect(effect: &StoryEffect) -> bool {
    matches!(
        effect,
        StoryEffect::Spatial(_)
            | StoryEffect::ShakeCamera { .. }
            | StoryEffect::SetCamera { .. }
            | StoryEffect::SetBackground { .. }
            | StoryEffect::ShowCharacter { .. }
            | StoryEffect::HideCharacter { .. }
            | StoryEffect::ActorMotion { .. }
            | StoryEffect::ActorClipMotion { .. }
            | StoryEffect::ActorBlur { .. }
            | StoryEffect::ActorTint { .. }
            | StoryEffect::ActorColorGrade { .. }
            | StoryEffect::SetCurtain { .. }
            | StoryEffect::Composition(_)
            | StoryEffect::Picture(_)
            | StoryEffect::WaitPictureReady(_)
            | StoryEffect::PlayBgm { .. }
            | StoryEffect::StopBgm { .. }
            | StoryEffect::SetBgmVolume { .. }
            | StoryEffect::PlayVoice { .. }
            | StoryEffect::Delay { .. }
            | StoryEffect::PlaySfx { .. }
            | StoryEffect::PlaySfxChannel { .. }
            | StoryEffect::StopSfxChannel { .. }
            | StoryEffect::SetSfxChannelVolume { .. }
            | StoryEffect::MovieBackground { .. }
            | StoryEffect::StopMovie { .. }
            | StoryEffect::MountUiOverlay { .. }
            | StoryEffect::UnmountUiOverlay { .. }
            | StoryEffect::HidePrinter { .. }
    )
}

#[derive(Debug, Error)]
pub(crate) enum StoryRuntimeError {
    #[error("story navigation is awaiting preparation; it cannot accept a host response")]
    NavigationPending,
    #[error(transparent)]
    Bytecode(#[from] ExecutionRuntimeError),
    #[error(transparent)]
    Capability(#[from] StoryHostError),
    #[error("choice requires a string prompt and a list of string options")]
    InvalidChoice,
    #[error("story control {0:?} cannot be issued by the main program")]
    UnexpectedMainControl(StoryControl),
    #[error("story control {0:?} is not supported inside a task closure")]
    UnsupportedTaskControl(StoryControl),
    #[error("story runtime is not waiting for a host response")]
    NotBlocked,
    #[error("story runtime snapshot requires an empty effect queue")]
    NotAtSnapshotBoundary,
    #[error("effect instance {0:?} has no pending host effect")]
    UnknownEffectInstance(EffectInstanceId),
    #[error("effect instance identifiers exhausted")]
    EffectInstancesExhausted,
    #[error("response does not match the pending story boundary")]
    InvalidResponse,
    #[error("request token is already bound or has no pending boundary/effect")]
    InvalidRequestBinding,
    #[error("invalid story runtime snapshot: {0}")]
    InvalidSnapshot(&'static str),
    #[error("operation {0} is not registered in this session")]
    UnknownOperation(u64),
    #[error("operation {0} was cancelled before producing a result")]
    OperationCancelled(u64),
    #[error("task {0} is not registered in this session")]
    UnknownTask(ExecutionId),
    #[error("replay divergence: {0}")]
    ReplayDivergence(String),
}

impl StoryRuntimeError {
    pub(crate) fn needs_wider_program(&self) -> bool {
        matches!(self, Self::Bytecode(ExecutionRuntimeError::Vm(hiraku_script::VmError::ProgramFingerprintMismatch)))
    }

    pub(crate) fn is_replay_divergence(&self) -> bool {
        matches!(
            self,
            Self::ReplayDivergence(_)
                | Self::Capability(StoryHostError::ReplayDivergence(_))
        )
    }
}

#[derive(Debug, Error)]
pub(crate) enum StoryEntryImportError {
    #[error(transparent)]
    Globals(#[from] hiraku_script::EntryGlobalsError),
    #[error(transparent)]
    Runtime(#[from] StoryRuntimeError),
    #[error("invalid entry baseline: {0}")]
    InvalidBaseline(String),
}

impl StoryEntryImportError {
    #[allow(dead_code)] // Consumed by Wave 3 widening retries.
    pub(crate) fn needs_wider_program(&self) -> bool {
        match self {
            Self::Globals(error) => error.needs_wider_program(),
            Self::Runtime(error) => error.needs_wider_program(),
            Self::InvalidBaseline(_) => false,
        }
    }
}

impl From<ExecutionEntryImportError> for StoryEntryImportError {
    fn from(error: ExecutionEntryImportError) -> Self {
        match error {
            ExecutionEntryImportError::Globals(error) => Self::Globals(error),
            ExecutionEntryImportError::Runtime(error) => {
                Self::Runtime(StoryRuntimeError::Bytecode(error))
            }
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod budget_tests;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod native_io_tests;
