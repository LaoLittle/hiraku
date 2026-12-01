use super::{ExecutionRuntimeSnapshot, ExecutionState};
use hiraku_script::{GlobalFrame, ObjectHeap, Vm, VmError, VmSnapshot};

/// Runtime-owned frames only; the canonical heap/globals are added exactly once.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct ExecutionUsage {
    frames: usize,
    slots: usize,
    bytes: usize,
}

impl ExecutionUsage {
    pub(super) fn vm(vm: &Vm) -> Self {
        Self {
            frames: vm.frame_depth(),
            slots: vm.frame_slots(),
            bytes: vm.value_bytes(),
        }
    }
    fn snapshot(vm: &VmSnapshot) -> Result<Self, VmError> {
        Ok(Self {
            frames: vm.call_stack.len().saturating_add(1),
            slots: vm.frame_slots(),
            bytes: vm.admitted_bytes()?,
        })
    }
    pub(super) fn payload(bytes: usize) -> Self {
        Self {
            bytes,
            ..Self::default()
        }
    }
    pub(super) fn shared(objects: &ObjectHeap, globals: &GlobalFrame) -> Self {
        Self {
            frames: 0,
            slots: globals.slot_count(),
            bytes: objects.value_bytes().saturating_add(globals.value_bytes()),
        }
    }
    pub(super) fn add(self, other: Self) -> Self {
        Self {
            frames: self.frames.saturating_add(other.frames),
            slots: self.slots.saturating_add(other.slots),
            bytes: self.bytes.saturating_add(other.bytes),
        }
    }
    pub(super) fn remove(self, other: Self) -> Result<Self, VmError> {
        Ok(Self {
            frames: self
                .frames
                .checked_sub(other.frames)
                .ok_or(VmError::ResourceLimit(
                    "execution frame accounting underflow",
                ))?,
            slots: self
                .slots
                .checked_sub(other.slots)
                .ok_or(VmError::ResourceLimit(
                    "execution slot accounting underflow",
                ))?,
            bytes: self
                .bytes
                .checked_sub(other.bytes)
                .ok_or(VmError::ResourceLimit(
                    "execution byte accounting underflow",
                ))?,
        })
    }
    pub(super) fn validate(self, shared: Self) -> Result<(), VmError> {
        let total = self.add(shared);
        Vm::admit_frame_usage(total.frames, total.slots, total.bytes)
    }
    pub(super) fn admit_outer(self, vm: &mut Vm) -> Result<(), VmError> {
        vm.set_outer_frame_budget(self.frames, self.slots, self.bytes)
    }
}

impl ExecutionState {
    /// Cold cancellation/replacement accounting; no session state is attached.
    pub(super) fn private_usage(&self) -> ExecutionUsage {
        self.callers
            .iter()
            .map(|(_, vm)| vm)
            .chain(self.initializer.iter().map(|(_, _, _, vm)| vm))
            .fold(ExecutionUsage::vm(&self.vm), |usage, vm| {
                usage.add(ExecutionUsage::vm(vm))
            })
            .add(ExecutionUsage::payload(self.scope_exit_bytes))
    }
}

impl ExecutionRuntimeSnapshot {
    fn private_usage(&self) -> Result<ExecutionUsage, VmError> {
        let mut usage = ExecutionUsage::default();
        for state in self.executions.values() {
            for vm in std::iter::once(&state.vm)
                .chain(state.callers.iter().map(|(_, vm)| vm))
                .chain(state.initializer.iter().map(|(_, _, _, vm)| vm))
            {
                usage = usage.add(ExecutionUsage::snapshot(vm)?);
            }
            if let Some((_, value)) = &state.scope_exit {
                usage = usage.add(ExecutionUsage::payload(value.admitted_bytes()?));
            }
        }
        Ok(usage)
    }

    /// Used before publication and before allocating any restored VM frames.
    pub(crate) fn admit_resources(&self) -> Result<(), VmError> {
        let vm_roots = self
            .executions
            .values()
            .flat_map(|state| {
                std::iter::once(&state.vm)
                    .chain(state.callers.iter().map(|(_, vm)| vm))
                    .chain(state.initializer.iter().map(|(_, _, _, vm)| vm))
            })
            .flat_map(VmSnapshot::object_roots);
        let scope_roots = self
            .executions
            .values()
            .filter_map(|state| state.scope_exit.as_ref().map(|(_, value)| value));
        self.objects.validate_roots(
            vm_roots
                .chain(self.globals.object_roots())
                .chain(scope_roots),
        )?;
        let bytes = self
            .globals
            .object_roots()
            .try_fold(self.objects.value_bytes(), |bytes, value| {
                Ok::<_, VmError>(bytes.saturating_add(value.admitted_bytes()?))
            })?;
        let shared = ExecutionUsage {
            frames: 0,
            slots: self.globals.values.len().saturating_add(self.dormant_modules.len()),
            bytes: self.dormant_modules.iter().fold(bytes, |total, name| total.saturating_add(name.len())),
        };
        self.private_usage()?.validate(shared)
    }
}
