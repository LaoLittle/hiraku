//! Register allocation and fixed-size runtime frame primitives.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::{MirFunction, Value, VirtualRegister};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Register(pub u16);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegisterAllocation {
    physical: Vec<Register>,
    pub register_count: u16,
}

impl RegisterAllocation {
    pub fn register_for(&self, virtual_register: VirtualRegister) -> Option<Register> {
        self.physical.get(virtual_register.0 as usize).copied()
    }

    pub fn registers(&self) -> &[Register] {
        &self.physical
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegisterAllocationError {
    TooManyRegisters(u32),
    InvalidSuccessor(u32),
}

/// Computes block liveness to a fixed point, builds an interference graph, and
/// greedily colors the graph in descending-degree order. Every virtual value
/// receives a physical register; this backend deliberately has no spill path.
pub fn allocate_registers(
    function: &MirFunction,
) -> Result<RegisterAllocation, RegisterAllocationError> {
    let count = function.virtual_register_count as usize;
    let mut block_use = vec![BTreeSet::new(); function.blocks.len()];
    let mut block_def = vec![BTreeSet::new(); function.blocks.len()];
    for (index, block) in function.blocks.iter().enumerate() {
        for instruction in &block.instructions {
            for register in instruction.used_registers() {
                if !block_def[index].contains(&register.0) {
                    block_use[index].insert(register.0);
                }
            }
            if let Some(register) = instruction.defined_register() {
                block_def[index].insert(register.0);
            }
        }
        for register in block.terminator.used_registers() {
            if !block_def[index].contains(&register.0) {
                block_use[index].insert(register.0);
            }
        }
    }

    let mut live_in = vec![BTreeSet::new(); function.blocks.len()];
    let mut live_out = vec![BTreeSet::new(); function.blocks.len()];
    loop {
        let mut changed = false;
        for index in (0..function.blocks.len()).rev() {
            let mut next_out = BTreeSet::new();
            for successor in function.blocks[index].terminator.successors() {
                let Some(successor_live) = live_in.get(successor.0 as usize) else {
                    return Err(RegisterAllocationError::InvalidSuccessor(successor.0));
                };
                next_out.extend(successor_live.iter().copied());
            }
            let mut next_in = block_use[index].clone();
            next_in.extend(
                next_out
                    .iter()
                    .filter(|register| !block_def[index].contains(register))
                    .copied(),
            );
            changed |= next_in != live_in[index] || next_out != live_out[index];
            live_in[index] = next_in;
            live_out[index] = next_out;
        }
        if !changed {
            break;
        }
    }

    let mut interference = vec![BTreeSet::<u32>::new(); count];
    for (index, block) in function.blocks.iter().enumerate() {
        let mut live = live_out[index].clone();
        live.extend(
            block
                .terminator
                .used_registers()
                .into_iter()
                .map(|register| register.0),
        );
        for instruction in block.instructions.iter().rev() {
            if let Some(defined) = instruction.defined_register() {
                for other in live.iter().copied().filter(|other| *other != defined.0) {
                    add_edge(&mut interference, defined.0, other);
                }
                live.remove(&defined.0);
            }
            live.extend(
                instruction
                    .used_registers()
                    .into_iter()
                    .map(|register| register.0),
            );
        }
    }

    let mut order = (0..function.virtual_register_count).collect::<Vec<_>>();
    order.sort_by_key(|register| {
        (
            std::cmp::Reverse(interference[*register as usize].len()),
            *register,
        )
    });
    let mut colors = vec![None::<u16>; count];
    let mut register_count = 0u32;
    for virtual_register in order {
        let occupied = interference[virtual_register as usize]
            .iter()
            .filter_map(|neighbor| colors[*neighbor as usize])
            .collect::<BTreeSet<_>>();
        let color = (0..=u16::MAX)
            .find(|candidate| !occupied.contains(candidate))
            .ok_or(RegisterAllocationError::TooManyRegisters(
                function.virtual_register_count,
            ))?;
        colors[virtual_register as usize] = Some(color);
        register_count = register_count.max(u32::from(color) + 1);
    }
    let register_count = u16::try_from(register_count)
        .map_err(|_| RegisterAllocationError::TooManyRegisters(function.virtual_register_count))?;
    Ok(RegisterAllocation {
        physical: colors
            .into_iter()
            .map(|color| Register(color.expect("every virtual register is colored")))
            .collect(),
        register_count,
    })
}

fn add_edge(graph: &mut [BTreeSet<u32>], left: u32, right: u32) {
    if let Some(edges) = graph.get_mut(left as usize) {
        edges.insert(right);
    }
    if let Some(edges) = graph.get_mut(right as usize) {
        edges.insert(left);
    }
}

#[derive(Clone)]
pub struct RegisterFrame {
    registers: Box<[crate::nanbox::Slot]>,
    heap: crate::value_heap::ValueHeap,
    immediate_values: usize,
    immediate_bytes: usize,
}

impl std::fmt::Debug for RegisterFrame {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("RegisterFrame").field("slots", &self.registers.len())
            .field("payload_bytes", &self.value_bytes()).finish_non_exhaustive()
    }
}

impl PartialEq for RegisterFrame {
    fn eq(&self, other: &Self) -> bool {
        self.values().eq(other.values())
    }
}

impl RegisterFrame {
    /// Copy a register without expanding immediate values or interned strings.
    pub fn copy(&mut self, dst: Register, src: Register) -> Result<(), crate::VmError> {
        let slot = *self
            .registers
            .get(src.0 as usize)
            .ok_or(crate::VmError::InvalidRegister(src))?;
        if dst.0 as usize >= self.len() {
            return Err(crate::VmError::InvalidRegister(dst));
        }
        if dst == src {
            return Ok(());
        }
        self.admit_copy(dst.0 as usize, &self.heap, slot)?;
        self.install(dst.0 as usize, crate::nanbox::Slot::EMPTY);
        let value = self.heap.duplicate(slot)?;
        self.install(dst.0 as usize, value);
        Ok(())
    }

    pub(crate) fn copy_from(
        &mut self,
        dst: usize,
        source: &Self,
        src: usize,
    ) -> Result<(), SlotCopyError> {
        let slot = *source.registers.get(src).ok_or(SlotCopyError::Source)?;
        if dst >= self.len() {
            return Err(SlotCopyError::Destination);
        }
        self.admit_copy(dst, &source.heap, slot).map_err(SlotCopyError::Heap)?;
        self.install(dst, crate::nanbox::Slot::EMPTY);
        let value = self.heap.copy_from(&source.heap, slot).map_err(SlotCopyError::Heap)?;
        self.install(dst, value);
        Ok(())
    }

    fn install(&mut self, index: usize, next: crate::nanbox::Slot) {
        let previous = std::mem::replace(&mut self.registers[index], next);
        self.immediate_values = self.immediate_values + usize::from(!crate::value_heap::has_payload(next)) - usize::from(!crate::value_heap::has_payload(previous));
        self.immediate_bytes = self.immediate_bytes + self.heap.immediate_bytes(next) - self.heap.immediate_bytes(previous);
        self.heap.release(previous);
    }

    fn admit_copy(&self, dst: usize, source: &crate::value_heap::ValueHeap, slot: crate::nanbox::Slot) -> Result<(), crate::VmError> {
        let old = self.registers[dst];
        if self.value_work().saturating_sub(self.heap.value_work(old)).saturating_add(source.value_work(slot)) > crate::limits::MAX_GRAPH_VALUES
            || self.value_bytes().saturating_sub(self.heap.value_bytes(old)).saturating_add(source.value_bytes(slot)) > crate::limits::MAX_VALUE_BYTES
        { return Err(crate::objects::graph::budget_error()); }
        Ok(())
    }

    pub(crate) fn value_work(&self) -> usize { self.immediate_values.saturating_add(self.heap.allocated_work()) }
    pub(crate) fn value_bytes(&self) -> usize { self.immediate_bytes.saturating_add(self.heap.allocated_bytes()) }
    pub(crate) fn copy_bytes_at(&self, index: usize) -> Option<usize> { self.registers.get(index).map(|slot| self.heap.copy_bytes(*slot)) }
    pub(crate) fn bytes_at(&self, index: usize) -> Option<usize> { self.registers.get(index).map(|slot| self.heap.value_bytes(*slot)) }

    pub(crate) fn is_initialized(&self, index: usize) -> Option<bool> {
        self.registers
            .get(index)
            .map(|value| *value != crate::nanbox::Slot::EMPTY)
    }
    pub fn new(register_count: u16) -> Self {
        Self::with_len(register_count as usize, crate::SharedStrings::default())
    }

    pub(crate) fn with_len(count: usize, strings: crate::SharedStrings) -> Self {
        Self {
            registers: vec![crate::nanbox::Slot::EMPTY; count].into_boxed_slice(),
            heap: crate::value_heap::ValueHeap::with_strings(strings),
            immediate_values: count,
            immediate_bytes: 0,
        }
    }

    pub(crate) fn from_values(mut values: Vec<Value>, strings: crate::SharedStrings) -> Result<Self, crate::VmError> {
        crate::objects::graph::admit_owned_values(&mut values)?;
        Self::from_admitted_values(values, strings)
    }

    pub(crate) fn from_admitted_values(values: Vec<Value>, strings: crate::SharedStrings) -> Result<Self, crate::VmError> {
        let mut heap = crate::value_heap::ValueHeap::with_strings(strings);
        let registers: Box<[crate::nanbox::Slot]> = values.into_iter().map(|value| heap.pack(value)).collect::<Result<_, _>>()?;
        let immediate_values = registers.iter().filter(|slot| !crate::value_heap::has_payload(**slot)).count();
        let immediate_bytes = registers.iter().map(|slot| heap.immediate_bytes(*slot)).sum();
        Ok(Self { registers, heap, immediate_values, immediate_bytes })
    }
    pub(crate) fn strings(&self) -> crate::SharedStrings {
        self.heap.strings.clone()
    }

    #[inline]
    pub(crate) fn uses_default_strings(&self) -> bool {
        self.heap.strings.is_default()
    }

    /// Writes a pre-interned immediate slot (`STRING`/`SYMBOL`/`SELECTOR`/`MODULE`)
    /// directly without allocating a `String` or hashing into `SharedStrings`.
    #[inline]
    pub(crate) fn write_interned(
        &mut self,
        register: Register,
        tag: u16,
        spur: lasso::Spur,
        new_bytes: usize,
    ) -> Result<(), crate::VmError> {
        use lasso::Key;
        let index = register.0 as usize;
        if index >= self.registers.len() {
            return Err(crate::VmError::InvalidRegister(register));
        }
        let previous = self.registers[index];
        let old_work = if crate::value_heap::has_payload(previous) {
            self.heap.value_work(previous)
        } else {
            1
        };
        let old_bytes = if crate::value_heap::has_payload(previous) {
            self.heap.value_bytes(previous)
        } else {
            self.heap.immediate_bytes(previous)
        };
        if self.value_work().saturating_sub(old_work).saturating_add(1)
            > crate::limits::MAX_GRAPH_VALUES
            || self
                .value_bytes()
                .saturating_sub(old_bytes)
                .saturating_add(new_bytes)
                > crate::limits::MAX_VALUE_BYTES
        {
            return Err(crate::objects::graph::budget_error());
        }
        let slot = crate::nanbox::Slot::tagged(tag, spur.into_usize() as u32);
        self.install(index, slot);
        Ok(())
    }

    pub fn len(&self) -> usize {
        self.registers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.registers.is_empty()
    }

    #[inline]
    pub fn read(&self, register: Register) -> Option<Value> {
        self.get(register.0 as usize)
    }

    pub(crate) fn get(&self, index: usize) -> Option<Value> {
        self.registers
            .get(index)
            .map(|slot| self.heap.unpack(*slot))
    }
    pub(crate) fn string(&self, register: Register) -> Result<&str, crate::VmError> {
        let slot = self.registers.get(register.0 as usize)
            .ok_or(crate::VmError::InvalidRegister(register))?;
        self.heap.string(*slot).ok_or(crate::VmError::TypeMismatch("string join expects String"))
    }

    #[inline]
    pub(crate) fn slot_and_heap(
        &self,
        register: Register,
    ) -> Result<(crate::nanbox::Slot, &crate::value_heap::ValueHeap), crate::VmError> {
        let slot = *self
            .registers
            .get(register.0 as usize)
            .ok_or(crate::VmError::InvalidRegister(register))?;
        Ok((slot, &self.heap))
    }

    #[inline]
    pub(crate) fn slot_and_heap_at(
        &self,
        index: usize,
    ) -> Option<(crate::nanbox::Slot, &crate::value_heap::ValueHeap)> {
        self.registers.get(index).map(|slot| (*slot, &self.heap))
    }

    /// Directly builds a `Node::Closure` in `dst` from `locals`' compact slots
    /// without unpacking/repacking `local_count` `Value::Uninitialized` entries.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn make_closure(
        &mut self,
        dst: Register,
        locals: &Self,
        capture_locals: &[u32],
        local_count: usize,
        module: Option<u32>,
        region: u32,
        type_bindings: Vec<(crate::SymbolId, crate::ScriptType)>,
        type_bytes: usize,
    ) -> Result<(), crate::VmError> {
        let index = dst.0 as usize;
        if index >= self.registers.len() {
            return Err(crate::VmError::InvalidRegister(dst));
        }
        let previous = self.registers[index];
        let outside_values =
            self.immediate_values - usize::from(!crate::value_heap::has_payload(previous));
        let outside_bytes = self.immediate_bytes - self.heap.immediate_bytes(previous);
        let next = self.heap.pack_closure_from_locals(
            previous,
            &locals.registers,
            &locals.heap,
            capture_locals,
            local_count,
            module,
            region,
            type_bindings,
            type_bytes,
            outside_values,
            outside_bytes,
        )?;
        self.registers[index] = next;
        self.immediate_values =
            outside_values + usize::from(!crate::value_heap::has_payload(next));
        self.immediate_bytes = outside_bytes + self.heap.immediate_bytes(next);
        Ok(())
    }


    #[inline]
    pub fn write(&mut self, register: Register, value: Value) -> Result<(), crate::VmError> {
        self.set(register.0 as usize, value)
    }

    pub(crate) fn set(&mut self, index: usize, value: Value) -> Result<(), crate::VmError> {
        if index >= self.registers.len() {
            crate::objects::graph::discard(value);
            return Err(crate::VmError::InvalidRegister(Register(u16::try_from(index).unwrap_or(u16::MAX))));
        }
        let previous = self.registers[index];
        let outside_values = self.immediate_values - usize::from(!crate::value_heap::has_payload(previous));
        let outside_bytes = self.immediate_bytes - self.heap.immediate_bytes(previous);
        let next = self.heap.replace(previous, value, outside_values, outside_bytes)?;
        self.registers[index] = next;
        self.immediate_values = outside_values + usize::from(!crate::value_heap::has_payload(next));
        self.immediate_bytes = outside_bytes + self.heap.immediate_bytes(next);
        Ok(())
    }

    /// Append only at an explicit host boundary; compiled slots never move.
    pub(crate) fn push(&mut self, value: Value) -> Result<(), crate::VmError> {
        if self.len() >= crate::limits::MAX_GRAPH_VALUES {
            crate::objects::graph::discard(value);
            return Err(crate::objects::graph::budget_error());
        }
        let admitted = crate::objects::graph::admit_work(&value).and_then(|work| {
            if self.value_work().saturating_add(work.values) > crate::limits::MAX_GRAPH_VALUES
                || self.value_bytes().saturating_add(work.bytes) > crate::limits::MAX_VALUE_BYTES { Err(crate::objects::graph::budget_error()) } else { Ok(()) }
        });
        if let Err(error) = admitted { crate::objects::graph::discard(value); return Err(error); }
        let value = self.heap.pack(value)?;
        self.immediate_values += usize::from(!crate::value_heap::has_payload(value));
        self.immediate_bytes += self.heap.immediate_bytes(value);
        let mut slots = std::mem::take(&mut self.registers).into_vec();
        slots.push(value);
        self.registers = slots.into_boxed_slice();
        Ok(())
    }

    pub fn values(&self) -> impl Iterator<Item = Value> + '_ {
        self.registers.iter().map(|slot| self.heap.unpack(*slot))
    }

    pub(crate) fn visit_objects(&self, visit: &mut (impl FnMut(crate::ObjectId) + ?Sized)) {
        let mut pending = Vec::new();
        for slot in &self.registers { self.heap.visit_objects(*slot, &mut pending, visit); }
    }
    /// Scalar arithmetic stays inside compact registers, including comparisons.
    #[inline(always)]
    pub fn binary(
        &mut self,
        dst: Register,
        op: crate::BinaryOp,
        left: Register,
        right: Register,
    ) -> Result<(), crate::VmError> {
        let a = *self
            .registers
            .get(left.0 as usize)
            .ok_or(crate::VmError::InvalidRegister(left))?;
        let b = *self
            .registers
            .get(right.0 as usize)
            .ok_or(crate::VmError::InvalidRegister(right))?;
        if let Some(value) = a.binary(op, b)? {
            if dst.0 as usize >= self.len() { return Err(crate::VmError::InvalidRegister(dst)); }
            self.install(dst.0 as usize, value);
            Ok(())
        } else {
            let value = crate::vm::binary(op, &self.heap.unpack(a), &self.heap.unpack(b))?;
            self.write(dst, value)
        }
    }
}


#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SlotCopyError {
    Source,
    Destination,
    Heap(crate::VmError),
}

#[cfg(test)]
mod tests {
    

    use super::*;

    #[test]
    fn copies_own_their_payload_and_allow_self_assignment() {
        let mut frame = RegisterFrame::new(3);
        for value in [
            Value::UInt(u64::MAX),
            Value::Int(i64::MIN),
            Value::Duration(crate::ScriptDuration::from_nanos(1)),
            Value::Duration(crate::ScriptDuration::from_nanos(i64::MIN)),
            Value::Duration(crate::ScriptDuration::from_nanos(i64::MAX)),
            Value::List(vec![Value::String("alice".into()), Value::Int(i64::MAX)]),
        ] {
            frame.write(Register(0), value.clone()).expect("source");
            frame.copy(Register(1), Register(0)).expect("copy");
            frame
                .copy(Register(1), Register(1))
                .expect("self assignment");
            frame
                .write(Register(0), Value::Unit)
                .expect("release source");
            assert_eq!(frame.read(Register(1)), Some(value.clone()));
            let mut other = RegisterFrame::new(1);
            other.copy_from(0, &frame, 1).expect("cross-frame copy");
            frame
                .write(Register(1), Value::Unit)
                .expect("release original");
            assert_eq!(other.read(Register(0)), Some(value));
        }
        assert_eq!(frame.heap.usage(), (0, 0));
    }

    #[test]
    fn invalid_copy_does_not_mutate_destination() {
        let mut frame = RegisterFrame::new(1);
        frame
            .write(Register(0), Value::UInt(u64::MAX))
            .expect("slot");
        assert_eq!(
            frame.copy(Register(0), Register(1)),
            Err(crate::VmError::InvalidRegister(Register(1)))
        );
        assert_eq!(
            frame.copy(Register(1), Register(0)),
            Err(crate::VmError::InvalidRegister(Register(1)))
        );
        assert_eq!(frame.read(Register(0)), Some(Value::UInt(u64::MAX)));
        assert_eq!(frame.heap.usage(), (0, 1));
    }

    #[test]
    fn immediate_and_escaped_integer_boundaries_roundtrip() {
        let mut frame = RegisterFrame::new(1);
        for value in [
            Value::Int(i64::MIN),
            Value::Int(i64::MAX),
            Value::Int(i32::MIN as i64),
            Value::Int(i32::MAX as i64),
            Value::UInt(u32::MAX as u64),
            Value::UInt(u64::MAX),
        ] {
            frame.write(Register(0), value.clone()).expect("slot");
            assert_eq!(frame.read(Register(0)), Some(value));
        }
    }

    #[test]
    fn arithmetic_crosses_inline_boundary_and_canonicalizes_nan() {
        let mut frame = RegisterFrame::new(3);
        frame
            .write(Register(0), Value::Int(i32::MAX as i64))
            .expect("slot");
        frame.write(Register(1), Value::Int(1)).expect("slot");
        frame
            .binary(Register(0), crate::BinaryOp::Add, Register(0), Register(1))
            .expect("promotes to wide integer");
        assert_eq!(
            frame.read(Register(0)),
            Some(Value::Int(i32::MAX as i64 + 1))
        );
        frame
            .binary(
                Register(0),
                crate::BinaryOp::Subtract,
                Register(0),
                Register(1),
            )
            .expect("returns to immediate");
        assert_eq!(frame.read(Register(0)), Some(Value::Int(i32::MAX as i64)));
        frame
            .write(Register(0), Value::Number(f64::INFINITY))
            .expect("slot");
        frame
            .binary(
                Register(2),
                crate::BinaryOp::Subtract,
                Register(0),
                Register(0),
            )
            .expect("IEEE NaN");
        assert!(matches!(frame.read(Register(2)), Some(Value::Number(n)) if n.is_nan()));
        frame
            .binary(
                Register(1),
                crate::BinaryOp::Equal,
                Register(2),
                Register(2),
            )
            .expect("IEEE comparison");
        assert_eq!(frame.read(Register(1)), Some(Value::Bool(false)));
    }

    #[test]
    fn frame_has_one_fixed_allocation_and_checked_access() {
        let mut frame = RegisterFrame::new(2);
        assert_eq!(frame.len(), 2);
        frame
            .write(Register(1), Value::Number(42.0))
            .expect("register exists");
        assert_eq!(frame.read(Register(1)), Some(Value::Number(42.0)));
        assert_eq!(
            frame.write(Register(2), Value::Null),
            Err(crate::VmError::InvalidRegister(Register(2)))
        );
    }
}
