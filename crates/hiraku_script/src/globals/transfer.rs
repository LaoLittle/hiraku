//! Retaining a global across a terminal jump must preserve both its heap
//! identity and the meaning of every symbol/module coordinate inside it.
use super::*;
use crate::{LinkedModule, LinkedProgram, SymbolId};

impl GlobalFrame {
    /// Prepare globals for an independently linked entry, without touching the
    /// source. A fingerprint mismatch means the destination closure lacks code
    /// or type metadata needed by a retained value; the host can try a wider link.
    pub fn transfer_to(&self, objects: &ObjectHeap, source: &LinkedProgram, destination: &LinkedProgram) -> Result<(Self, ObjectHeap), VmError> {
        let mut heap = objects.clone();
        if Arc::ptr_eq(&source.modules, &destination.modules) {
            let mut frame = self.clone();
            frame.session = next_session();
            return Ok((frame, heap));
        }
        heap.collect_with_roots(|visit| { self.visit_object_roots(visit); Ok(()) })?;
        let mut coordinates = Coordinates { source, destination, symbols: BTreeMap::new() };
        heap.rebase_values(|value| coordinates.value(value))?;
        let mut frame = Self::new(destination.globals.clone());
        for (old, (name, mut value)) in self.names().zip(self.values()).enumerate() {
            let readonly = self.is_read_only(old as u32);
            if value == Value::Uninitialized && !readonly { continue; }
            coordinates.value(&mut value)?;
            let slot = if let Some(slot) = destination.globals.slot(name) {
                frame.slots.set(slot as usize, value)?;
                slot
            } else {
                let slot = u32::try_from(frame.slots.len()).map_err(|_| VmError::FrameShapeMismatch)?;
                frame.slots.push(value)?;
                frame.extra_names.push(name.to_owned());
                frame.extra_slots.insert(name.to_owned(), slot);
                frame.read_only.resize(frame.slots.len().div_ceil(64), 0);
                slot
            };
            if readonly { frame.read_only[slot as usize / 64] |= 1 << (slot % 64); }
        }
        frame.freeze_pending = true;
        Ok((frame, heap))
    }
}

struct Coordinates<'a> {
    source: &'a LinkedProgram,
    destination: &'a LinkedProgram,
    symbols: BTreeMap<SymbolId, SymbolId>,
}

impl<'a> Coordinates<'a> {
    fn counterpart(&self, owner: &LinkedModule) -> Result<&'a LinkedModule, VmError> {
        let source = owner.bytecode.debug.source.as_ref();
        self.destination.modules.iter().find(|module| {
            owner.name == module.name && owner.bytecode.source_hash == module.bytecode.source_hash
                && (owner.name.is_some() || source.zip(module.bytecode.debug.source.as_ref()).is_some_and(|(old, new)| old.path == new.path))
        }).ok_or(VmError::ProgramFingerprintMismatch)
    }

    fn symbol(&mut self, id: SymbolId) -> Result<SymbolId, VmError> {
        if let Some(&mapped) = self.symbols.get(&id) { return Ok(mapped); }
        // Private nominal names in the canonical manifest contain a *local*
        // module id. Look them up by declaration owner rather than spelling.
        let private = self.source.modules.iter().find_map(|module| {
            module.private_nominals.iter().find(|(_, canonical)| *canonical == id).map(|(local, _)| (module, *local))
        });
        let mapped = if let Some((owner, local)) = private {
            let next = self.counterpart(owner)?;
            let name = owner.bytecode.symbols.resolve(local).ok_or(VmError::ProgramFingerprintMismatch)?;
            next.private_nominals.iter().find(|(local, _)| next.bytecode.symbols.resolve(*local) == Some(name)).map(|(_, canonical)| *canonical)
        } else {
            self.source.modules[0].execution_bytecode().symbols.resolve(id)
                .and_then(|name| self.destination.modules[0].execution_bytecode().symbols.find(name))
        }.ok_or(VmError::ProgramFingerprintMismatch)?;
        self.symbols.insert(id, mapped);
        Ok(mapped)
    }

    fn owner(&self, module: &mut Option<u32>) -> Result<bool, VmError> {
        let id = module.as_mut().ok_or(VmError::ProgramFingerprintMismatch)?;
        let old = self.source.modules.get(*id as usize).ok_or(VmError::ProgramFingerprintMismatch)?;
        let next = self.counterpart(old)?.id.0;
        let changed = next != *id;
        *id = next;
        Ok(changed)
    }

    fn value(&mut self, value: &mut Value) -> Result<bool, VmError> {
        let mut changed = false;
        match value {
            Value::Typed { type_id, value } => {
                let next = self.symbol(*type_id)?;
                changed = next != *type_id;
                *type_id = next;
                changed |= self.value(value)?;
            }
            Value::Function { module, symbol } => {
                changed = self.owner(module)?;
                let next = self.symbol(*symbol)?;
                changed |= *symbol != next;
                *symbol = next;
            }
            Value::Closure { module, captures, objects, type_bindings, .. } => {
                changed = self.owner(module)?;
                for (symbol, ty) in type_bindings {
                    let next = self.symbol(*symbol)?;
                    changed |= next != *symbol;
                    *symbol = next;
                    let mut error = None;
                    let mapped = crate::contract::map_type_symbols(ty, &mut |id| self.symbol(id).unwrap_or_else(|e| { error = Some(e); id }));
                    if let Some(error) = error { return Err(error); }
                    changed |= mapped != *ty;
                    *ty = mapped;
                }
                for capture in captures { changed |= self.value(capture)?; }
                if let Some(heap) = objects {
                    heap.rebase_values(|value| { let mapped = self.value(value)?; changed |= mapped; Ok(mapped) })?;
                }
            }
            Value::Optional(Some(value)) => changed = self.value(value)?,
            Value::Map(values) => for value in values.values_mut() { changed |= self.value(value)?; },
            Value::List(values) | Value::Tuple(values) => for value in values { changed |= self.value(value)?; },
            Value::TextTemplate(template) => for value in Arc::make_mut(&mut template.captures).values_mut() { changed |= self.value(value)?; },
            // Object ids are preserved by the heap; native handles use stable
            // host type ids, not the linked nominal symbol table.
            Value::Object(_) | Value::Unit | Value::Optional(None) | Value::Null | Value::Uninitialized | Value::Ellipsis
            | Value::Bool(_) | Value::Int(_) | Value::UInt(_) | Value::Number(_) | Value::Percent(_) | Value::Duration(_)
            | Value::String(_) | Value::Symbol(_) | Value::Selector(_) | Value::Module(_) | Value::Handle { .. } | Value::Task(_) => (),
        }
        Ok(changed)
    }
}
