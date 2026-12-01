use std::collections::{BTreeMap, VecDeque};

use hiraku_script::Value;

use crate::script::capabilities::{StoryCallOutcome, StoryHostError, StoryNativeHost};
use crate::script::execution_runtime::ExecutionId;
use crate::script::story_runtime::{StoryRuntime, StoryRuntimeError};
use crate::storage::StorageTask;
use hiraku_script::BuiltinCall;
use hiraku_storage::{RuntimeActivity, begin_runtime_activity};
use std::sync::atomic::{AtomicU64, Ordering};

type Observation = (crate::script::replay::ReplayPoint, crate::state::StoredValue);

#[derive(Clone, Copy, PartialEq, Eq)]
struct Owner {
    generation: u64,
    call: u64,
    execution: ExecutionId,
}

struct Completed {
    owner: Owner,
    value: Result<Value, String>,
    _activity: RuntimeActivity,
}

struct Pending {
    owner: Owner,
    task: StorageTask<Completed>,
    activity: RuntimeActivity,
    observation: Option<Option<crate::script::replay::ReplayPoint>>,
}

struct Recording {
    pending: Option<Owner>,
    observation: Option<Observation>,
}

/// Transport ownership is transient. A checkpoint cannot detach a live native
/// write from its VM, nor restore it by executing the write a second time.
pub(super) struct NativeIo {
    generation: u64,
    next_call: u64,
    pending: BTreeMap<ExecutionId, Pending>,
    recordings: VecDeque<Recording>,
}

impl Default for NativeIo {
    fn default() -> Self {
        static GENERATION: AtomicU64 = AtomicU64::new(1);
        Self {
            generation: GENERATION
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                    value.checked_add(1)
                })
                .expect("story native IO generation exhausted"),
            next_call: 0,
            pending: BTreeMap::new(),
            recordings: VecDeque::new(),
        }
    }
}

impl StoryRuntime {
    pub(crate) fn has_pending_native_io(&self) -> bool {
        !self.native_io.pending.is_empty()
    }

    pub(crate) fn call_native_storage(
        &mut self,
        execution: ExecutionId,
        call: &BuiltinCall,
        observation: Option<Option<crate::script::replay::ReplayPoint>>,
    ) -> Result<StoryCallOutcome, StoryHostError> {
        match self.host.call(call) {
            Err(StoryHostError::WouldBlock) => {
                if !self.execution.is_waiting_for_host(execution)
                    || self.native_io.pending.contains_key(&execution)
                {
                    return Err(StoryHostError::InvalidArguments(
                        "native IO has no unique waiting execution",
                    ));
                }
                let activity = begin_runtime_activity()
                    .map_err(|error| StoryHostError::Native(error.to_string()))?;
                let worker_activity = begin_runtime_activity()
                    .map_err(|error| StoryHostError::Native(error.to_string()))?;
                let owner = Owner {
                    generation: self.native_io.generation,
                    call: self.native_io.next_call,
                    execution,
                };
                self.native_io.next_call = self.native_io.next_call.checked_add(1).ok_or(
                    StoryHostError::InvalidArguments(
                        "native IO call identifiers exhausted",
                    ),
                )?;
                let call = call.clone();
                let symbols = if matches!(
                    self.host.native_name(call.builtin),
                    Some("profile.read_any" | "profile.write_any")
                ) {
                    self.execution.canonical_symbols().clone()
                } else {
                    Default::default()
                };
                let task = StorageTask::spawn(async move {
                    // Pure reads may be cancelled before this body starts. Once
                    // entered, the worker guard follows any accepted bytes into
                    // the durability barrier, even if the host cancels its VM.
                    let value = if worker_activity.is_current() {
                        StoryNativeHost::storage_call(&call, symbols).await
                    } else {
                        Err("native IO storage generation was replaced".into())
                    };
                    Ok(Completed {
                        owner,
                        value,
                        _activity: worker_activity,
                    })
                });
                if observation.is_some() {
                    self.native_io.recordings.push_back(Recording {
                        pending: Some(owner),
                        observation: None,
                    });
                }
                self.native_io.pending.insert(
                    execution,
                    Pending {
                        owner,
                        task,
                        activity,
                        observation,
                    },
                );
                Ok(StoryCallOutcome::PendingStorage)
            }
            Ok(outcome) => {
                if let Some(signature) = observation {
                    let observation = match &outcome {
                        StoryCallOutcome::Return(value) => {
                            self.encode_native_observation(signature, value)
                        }
                        _ => {
                            self.unrecordable_input = true;
                            None
                        }
                    };
                    if self.native_io.recordings.is_empty() {
                        self.native_trace.extend(observation);
                    } else {
                        self.native_io.recordings.push_back(Recording {
                            pending: None,
                            observation,
                        });
                    }
                }
                Ok(outcome)
            }
            Err(error) => Err(error),
        }
    }

    fn encode_native_observation(
        &mut self,
        signature: Option<crate::script::replay::ReplayPoint>,
        value: &Value,
    ) -> Option<Observation> {
        if let Some(signature) = signature {
            if let Ok(encoded) =
                hiraku_script::persistence::to_value(value, self.execution.canonical_symbols())
                    .and_then(|value| {
                        hiraku_script::hson::to_string(&value).map_err(|error| error.to_string())
                    })
            {
                return Some((signature, crate::state::StoredValue::String(encoded)));
            }
        }
        self.unrecordable_input = true;
        None
    }

    fn flush_native_observations(&mut self) {
        while self
            .native_io
            .recordings
            .front()
            .is_some_and(|record| record.pending.is_none())
        {
            self.native_trace.extend(
                self.native_io
                    .recordings
                    .pop_front()
                    .expect("observed front")
                    .observation,
            );
        }
    }

    pub(super) fn cancel_native_io(&mut self, execution: Option<ExecutionId>) {
        self.native_io
            .pending
            .retain(|owner, _| execution.is_some_and(|execution| execution != *owner));
        self.native_io.recordings.retain(|record| {
            record
                .pending
                .is_none_or(|owner| execution.is_some_and(|execution| execution != owner.execution))
        });
        self.flush_native_observations();
    }

    pub(crate) fn poll_native_io(&mut self) -> Result<(), StoryRuntimeError> {
        // A published completion is consumed once, then checked against the
        // retained VM owner before observation or resume.
        let mut cursor = std::ops::Bound::Unbounded;
        loop {
            let next = self
                .native_io
                .pending
                .range_mut((cursor, std::ops::Bound::Unbounded))
                .find_map(|(execution, pending)| {
                    pending.task.take().map(|result| (*execution, result))
                });
            let Some((execution, result)) = next else {
                break;
            };
            cursor = std::ops::Bound::Excluded(execution);
            let pending = self
                .native_io
                .pending
                .remove(&execution)
                .expect("polled native IO owner");
            if pending.owner.generation != self.native_io.generation
                || !pending.activity.is_current()
                || !self.execution.is_waiting_for_host(execution)
            {
                self.cancel_native_io(Some(execution));
                continue;
            }
            let completed = result.map_err(StoryHostError::Native)?;
            if completed.owner != pending.owner {
                return Err(StoryHostError::InvalidArguments(
                    "native IO completion owner changed",
                )
                .into());
            }
            let value = completed.value.map_err(StoryHostError::Native)?;
            if let Some(signature) = pending.observation {
                let observation = self.encode_native_observation(signature, &value);
                let record = self
                    .native_io
                    .recordings
                    .iter_mut()
                    .find(|record| record.pending == Some(pending.owner))
                    .ok_or(StoryHostError::InvalidArguments(
                        "native IO observation owner changed",
                    ))?;
                record.pending = None;
                record.observation = observation;
                self.flush_native_observations();
            }
            self.execution.resume(execution, value)?;
        }
        Ok(())
    }
}
