//! Retaining a global across a terminal jump or entry migration must preserve
//! both its heap identity and the meaning of every symbol/module coordinate inside it.
use super::entry::{
    EntryCoordinates, EntryGlobalsError, carry_dormant_metadata_for_transfer, module_code_hash,
};
use super::*;
use crate::{LinkedModule, LinkedProgram, SymbolId};

impl GlobalFrame {
    /// Prepare globals for an independently linked entry, without touching the
    /// source. A fingerprint mismatch means the destination closure lacks code
    /// or type metadata needed by a retained value; the host can try a wider link.
    pub fn transfer_to(
        &self,
        objects: &ObjectHeap,
        source: &LinkedProgram,
        destination: &LinkedProgram,
    ) -> Result<(Self, ObjectHeap), VmError> {
        if Arc::ptr_eq(&source.modules, &destination.modules) {
            let mut frame = self.clone();
            frame.session = next_session();
            return Ok((frame, objects.clone()));
        }
        if self.dormant_metadata.is_some()
            || self
                .extra_names
                .iter()
                .any(|name| destination.globals.slot(name).is_some())
        {
            // Values use live symbol IDs, while dormant declarations use their own
            // compact IDs. Export merges both into a single coordinate space before
            // import validates surviving roots, layouts and initialized modules.
            let dormant_modules = self
                .dormant_metadata
                .iter()
                .flat_map(|metadata| &metadata.initialized_modules)
                .filter(|name| {
                    !source
                        .modules
                        .iter()
                        .any(|module| module.name.as_ref() == Some(name))
                })
                .cloned()
                .collect();
            return self
                .export_entry(source, dormant_modules)
                .and_then(|entry| Self::import_entry(&entry, objects, destination))
                .map(|imported| (imported.frame, imported.objects))
                .map_err(|error| match error {
                    EntryGlobalsError::NeedsWiderProgram { .. } => {
                        VmError::ProgramFingerprintMismatch
                    }
                    EntryGlobalsError::Vm(error) => error,
                    other => VmError::InvalidSnapshot(other.to_string()),
                });
        }
        let mut heap = objects.clone();
        heap.collect_with_roots(|visit| {
            self.visit_object_roots(visit);
            Ok(())
        })?;
        let mut coordinates = Coordinates::new(CoordinateSource::Linked(source), destination);
        heap.rebase_values(|value| {
            coordinates
                .value(value)
                .map_err(CoordinateError::into_vm_error)
        })?;
        let mut frame = Self::new(destination.globals.clone());
        for (old, (name, mut value)) in self.names().zip(self.values()).enumerate() {
            let readonly = self.is_read_only(old as u32);
            if value == Value::Uninitialized && !readonly {
                continue;
            }
            coordinates
                .value(&mut value)
                .map_err(CoordinateError::into_vm_error)?;
            let slot = if let Some(slot) = destination.globals.slot(name) {
                frame.slots.set(slot as usize, value)?;
                slot
            } else {
                let slot =
                    u32::try_from(frame.slots.len()).map_err(|_| VmError::FrameShapeMismatch)?;
                frame.slots.push(value)?;
                frame.extra_names.push(name.to_owned());
                frame.extra_slots.insert(name.to_owned(), slot);
                frame.read_only.resize(frame.slots.len().div_ceil(64), 0);
                slot
            };
            if readonly {
                frame.read_only[slot as usize / 64] |= 1 << (slot % 64);
            }
        }
        frame.dormant_metadata = carry_dormant_metadata_for_transfer(
            self,
            source,
            destination,
            &frame.extra_names,
        );
        frame.freeze_pending = true;
        Ok((frame, heap))
    }
}

#[derive(Clone, Copy)]
pub(super) enum CoordinateSource<'a> {
    Linked(&'a LinkedProgram),
    Saved(&'a EntryCoordinates),
}

#[derive(Debug)]
pub(super) enum CoordinateError {
    MissingModule { label: String },
    ChangedModuleCode { label: String },
    MissingSymbol { name: String },
    MissingPrivateNominal { module: String, declaration: String },
    InvalidCoordinate(String),
    Vm(VmError),
}

impl From<VmError> for CoordinateError {
    fn from(error: VmError) -> Self {
        Self::Vm(error)
    }
}

impl CoordinateError {
    pub(super) fn into_vm_error(self) -> VmError {
        match self {
            Self::Vm(error) => error,
            Self::MissingModule { .. }
            | Self::ChangedModuleCode { .. }
            | Self::MissingSymbol { .. }
            | Self::MissingPrivateNominal { .. }
            | Self::InvalidCoordinate(_) => VmError::ProgramFingerprintMismatch,
        }
    }

    pub(super) fn into_entry_error(self, callable_context: bool) -> EntryGlobalsError {
        match self {
            Self::MissingModule { label } => EntryGlobalsError::NeedsWiderProgram {
                detail: format!("destination program lacks required module `{label}`"),
            },
            Self::ChangedModuleCode { label } => {
                if callable_context {
                    EntryGlobalsError::IncompatibleCallableOwner { module: label }
                } else {
                    EntryGlobalsError::IncompatiblePrivateNominal {
                        module: label,
                        declaration: String::new(),
                    }
                }
            }
            Self::MissingSymbol { name } => EntryGlobalsError::NeedsWiderProgram {
                detail: format!("destination program lacks symbol `{name}`"),
            },
            Self::MissingPrivateNominal {
                module,
                declaration,
            } => EntryGlobalsError::IncompatiblePrivateNominal {
                module,
                declaration,
            },
            Self::InvalidCoordinate(message) => EntryGlobalsError::InvalidSnapshot(message),
            Self::Vm(error) => EntryGlobalsError::Vm(error),
        }
    }
}

fn module_label(name: Option<&str>, source_path: Option<&str>, index: u32) -> String {
    if let Some(name) = name {
        name.to_owned()
    } else if let Some(path) = source_path {
        path.to_owned()
    } else {
        format!("module#{index}")
    }
}

pub(super) struct Coordinates<'a> {
    source: CoordinateSource<'a>,
    destination: &'a LinkedProgram,
    symbols: BTreeMap<SymbolId, SymbolId>,
    dest_code_hashes: Vec<Option<[u8; 32]>>,
}

impl<'a> Coordinates<'a> {
    pub(super) fn new(source: CoordinateSource<'a>, destination: &'a LinkedProgram) -> Self {
        Self {
            source,
            destination,
            symbols: BTreeMap::new(),
            dest_code_hashes: vec![None; destination.modules.len()],
        }
    }

    pub(super) fn is_private_nominal(&self, id: SymbolId) -> Option<(u32, &str)> {
        match self.source {
            CoordinateSource::Linked(source) => {
                source.modules.iter().enumerate().find_map(|(index, module)| {
                    module
                        .private_nominals
                        .iter()
                        .find(|(_, canonical)| *canonical == id)
                        .and_then(|(local, _)| {
                            module
                                .bytecode
                                .symbols
                                .resolve(*local)
                                .map(|name| (index as u32, name))
                        })
                })
            }
            CoordinateSource::Saved(saved) => {
                saved.modules.iter().enumerate().find_map(|(index, module)| {
                    module
                        .private_nominals
                        .iter()
                        .find(|(canonical, _)| *canonical == id)
                        .map(|(_, name)| (index as u32, name.as_str()))
                })
            }
        }
    }

    pub(super) fn resolve_source_symbol(&self, id: SymbolId) -> Option<&str> {
        match self.source {
            CoordinateSource::Linked(source) => source
                .modules
                .first()
                .and_then(|module| module.execution_bytecode().symbols.resolve(id)),
            CoordinateSource::Saved(saved) => saved.symbols.resolve(id),
        }
    }

    fn dest_code_hash(&mut self, index: usize) -> [u8; 32] {
        if let Some(hash) = self.dest_code_hashes[index] {
            return hash;
        }
        let hash = module_code_hash(&self.destination.modules[index]);
        self.dest_code_hashes[index] = Some(hash);
        hash
    }

    fn counterpart_by_index(&mut self, module_id: u32) -> Result<&'a LinkedModule, CoordinateError> {
        match self.source {
            CoordinateSource::Linked(source) => {
                let owner = source.modules.get(module_id as usize).ok_or_else(|| {
                    CoordinateError::InvalidCoordinate(format!("unknown source module {module_id}"))
                })?;
                let source_debug = owner.bytecode.debug.source.as_ref();
                self.destination
                    .modules
                    .iter()
                    .find(|module| {
                        owner.name == module.name
                            && owner.bytecode.source_hash == module.bytecode.source_hash
                            && (owner.name.is_some()
                                || source_debug
                                    .zip(module.bytecode.debug.source.as_ref())
                                    .is_some_and(|(old, new)| old.path == new.path))
                    })
                    .ok_or_else(|| CoordinateError::MissingModule {
                        label: module_label(
                            owner.name.as_deref(),
                            source_debug.map(|source| source.path.as_str()),
                            module_id,
                        ),
                    })
            }
            CoordinateSource::Saved(saved) => {
                let old = saved.modules.get(module_id as usize).ok_or_else(|| {
                    CoordinateError::InvalidCoordinate(format!("unknown saved module {module_id}"))
                })?;
                let label =
                    module_label(old.name.as_deref(), old.source_path.as_deref(), module_id);
                let candidate = if let Some(name) = old.name.as_deref() {
                    self.destination
                        .modules
                        .iter()
                        .find(|module| module.name.as_deref() == Some(name))
                } else if let Some(path) = old.source_path.as_deref() {
                    self.destination.modules.iter().find(|module| {
                        module.name.is_none()
                            && module
                                .bytecode
                                .debug
                                .source
                                .as_ref()
                                .map(|source| source.path.as_str())
                                == Some(path)
                    })
                } else {
                    self.destination
                        .modules
                        .get(module_id as usize)
                        .filter(|module| {
                            module.name.is_none() && module.bytecode.debug.source.is_none()
                        })
                        .or_else(|| {
                            let mut matches = self.destination.modules.iter().filter(|module| {
                                module.name.is_none() && module.bytecode.debug.source.is_none()
                            });
                            let first = matches.next()?;
                            if matches.next().is_none() {
                                Some(first)
                            } else {
                                None
                            }
                        })
                };
                let Some(dest_mod) = candidate else {
                    return Err(CoordinateError::MissingModule { label });
                };
                let dest_hash = self.dest_code_hash(dest_mod.id.0 as usize);
                if old.source_hash != dest_mod.bytecode.source_hash || old.code_hash != dest_hash {
                    return Err(CoordinateError::ChangedModuleCode { label });
                }
                Ok(dest_mod)
            }
        }
    }

    pub(super) fn symbol(&mut self, id: SymbolId) -> Result<SymbolId, CoordinateError> {
        if let Some(&mapped) = self.symbols.get(&id) {
            return Ok(mapped);
        }
        // Private nominal names in the canonical manifest contain a *local*
        // module id. Look them up by declaration owner rather than spelling.
        let private = self
            .is_private_nominal(id)
            .map(|(owner, name)| (owner, name.to_owned()));
        let mapped = if let Some((owner_index, decl_name)) = private {
            let next = match self.counterpart_by_index(owner_index) {
                Ok(next) => next,
                Err(CoordinateError::ChangedModuleCode { label }) => {
                    return Err(CoordinateError::MissingPrivateNominal {
                        module: label,
                        declaration: decl_name,
                    });
                }
                Err(error) => return Err(error),
            };
            next.private_nominals
                .iter()
                .find(|(local, _)| {
                    next.bytecode.symbols.resolve(*local) == Some(decl_name.as_str())
                })
                .map(|(_, canonical)| *canonical)
                .ok_or_else(|| CoordinateError::MissingPrivateNominal {
                    module: module_label(
                        next.name.as_deref(),
                        next.bytecode
                            .debug
                            .source
                            .as_ref()
                            .map(|source| source.path.as_str()),
                        next.id.0,
                    ),
                    declaration: decl_name,
                })?
        } else {
            let name = self
                .resolve_source_symbol(id)
                .ok_or_else(|| {
                    CoordinateError::InvalidCoordinate(format!("unknown source symbol {}", id.0))
                })?
                .to_owned();
            self.destination
                .modules
                .first()
                .and_then(|module| module.execution_bytecode().symbols.find(&name))
                .ok_or(CoordinateError::MissingSymbol { name })?
        };
        self.symbols.insert(id, mapped);
        Ok(mapped)
    }

    fn owner(&mut self, module: &mut Option<u32>) -> Result<(bool, &'a LinkedModule), CoordinateError> {
        let id = module.as_mut().ok_or_else(|| {
            CoordinateError::InvalidCoordinate("callable value has no owning module".into())
        })?;
        let next_mod = self.counterpart_by_index(*id)?;
        let next = next_mod.id.0;
        let changed = next != *id;
        *id = next;
        Ok((changed, next_mod))
    }

    pub(super) fn value(&mut self, value: &mut Value) -> Result<bool, CoordinateError> {
        let mut changed = false;
        match value {
            Value::Typed { type_id, value } => {
                let next = self.symbol(*type_id)?;
                changed = next != *type_id;
                *type_id = next;
                changed |= self.value(value)?;
            }
            Value::Function { module, symbol } => {
                let (owner_changed, _) = self.owner(module)?;
                changed = owner_changed;
                let next = self.symbol(*symbol)?;
                changed |= *symbol != next;
                *symbol = next;
            }
            Value::Closure {
                module,
                captures,
                objects,
                type_bindings,
                ..
            } => {
                let (owner_changed, _) = self.owner(module)?;
                changed = owner_changed;
                for (symbol, ty) in type_bindings {
                    let next = self.symbol(*symbol)?;
                    changed |= next != *symbol;
                    *symbol = next;
                    let mut error = None;
                    let mapped = crate::contract::map_type_symbols(ty, &mut |id| {
                        self.symbol(id).unwrap_or_else(|e| {
                            if error.is_none() {
                                error = Some(e);
                            }
                            id
                        })
                    });
                    if let Some(error) = error {
                        return Err(error);
                    }
                    changed |= mapped != *ty;
                    *ty = mapped;
                }
                for capture in captures {
                    changed |= self.value(capture)?;
                }
                if let Some(heap) = objects {
                    heap.rebase_values(|value| {
                        let mapped = self.value(value)?;
                        changed |= mapped;
                        Ok::<bool, CoordinateError>(mapped)
                    })?;
                }
            }
            Value::Optional(Some(value)) => changed = self.value(value)?,
            Value::Map(values) => {
                for value in values.values_mut() {
                    changed |= self.value(value)?;
                }
            }
            Value::List(values) | Value::Tuple(values) => {
                for value in values {
                    changed |= self.value(value)?;
                }
            }
            Value::TextTemplate(template) => {
                for value in Arc::make_mut(&mut template.captures).values_mut() {
                    changed |= self.value(value)?;
                }
            }
            // Object ids are preserved by the heap; native handles use stable
            // host type ids, not the linked nominal symbol table.
            Value::Object(_)
            | Value::Unit
            | Value::Optional(None)
            | Value::Null
            | Value::Uninitialized
            | Value::Ellipsis
            | Value::Bool(_)
            | Value::Int(_)
            | Value::UInt(_)
            | Value::Number(_)
            | Value::Percent(_)
            | Value::Duration(_)
            | Value::String(_)
            | Value::Symbol(_)
            | Value::Selector(_)
            | Value::Module(_)
            | Value::Handle { .. }
            | Value::Task(_) => (),
        }
        Ok(changed)
    }

    /// Rebase a value during conservative entry import, reusing the same
    /// coordinate resolution while returning typed `EntryGlobalsError`s and
    /// verifying nominal/callable invariants.
    pub(super) fn value_for_entry(
        &mut self,
        value: &mut Value,
        on_typed: &mut impl FnMut(&mut Self, SymbolId, SymbolId) -> Result<(), EntryGlobalsError>,
    ) -> Result<bool, EntryGlobalsError> {
        let mut changed = false;
        match value {
            Value::Typed { type_id, value } => {
                let old_id = *type_id;
                let next = self
                    .symbol(old_id)
                    .map_err(|error| error.into_entry_error(false))?;
                on_typed(self, old_id, next)?;
                changed = next != old_id;
                *type_id = next;
                changed |= self.value_for_entry(value, on_typed)?;
            }
            Value::Function { module, symbol } => {
                let mut target_module = *module;
                let mut target_symbol = *symbol;
                if let (CoordinateSource::Saved(saved), Some(caller_id)) = (self.source, *module)
                    && let Some(caller_mod) = saved.modules.get(caller_id as usize)
                    && let Some(&(_, def_mod, def_sym)) = caller_mod
                        .function_targets
                        .iter()
                        .find(|(sym, _, _)| *sym == *symbol)
                {
                    target_module = Some(def_mod);
                    target_symbol = def_sym;
                }
                let (_, next_mod) = self
                    .owner(&mut target_module)
                    .map_err(|error| error.into_entry_error(true))?;
                let next_sym = self
                    .symbol(target_symbol)
                    .map_err(|error| error.into_entry_error(true))?;
                if next_mod.execution_bytecode().function_index(next_sym).is_none()
                    && next_mod.resolve_execution(next_sym).is_none()
                {
                    let label = module_label(
                        next_mod.name.as_deref(),
                        next_mod
                            .bytecode
                            .debug
                            .source
                            .as_ref()
                            .map(|source| source.path.as_str()),
                        next_mod.id.0,
                    );
                    return Err(EntryGlobalsError::IncompatibleCallableOwner { module: label });
                }
                changed = *module != target_module || *symbol != next_sym;
                *module = target_module;
                *symbol = next_sym;
            }
            Value::Closure {
                module,
                region,
                captures,
                objects,
                type_bindings,
            } => {
                let (owner_changed, next_mod) = self
                    .owner(module)
                    .map_err(|error| error.into_entry_error(true))?;
                if (*region as usize) >= next_mod.execution_bytecode().regions.len() {
                    let label = module_label(
                        next_mod.name.as_deref(),
                        next_mod
                            .bytecode
                            .debug
                            .source
                            .as_ref()
                            .map(|source| source.path.as_str()),
                        next_mod.id.0,
                    );
                    return Err(EntryGlobalsError::IncompatibleCallableOwner { module: label });
                }
                changed = owner_changed;
                for (symbol, ty) in type_bindings {
                    let next = self
                        .symbol(*symbol)
                        .map_err(|error| error.into_entry_error(false))?;
                    changed |= next != *symbol;
                    *symbol = next;
                    let mut error = None;
                    let mapped = crate::contract::map_type_symbols(ty, &mut |id| {
                        self.symbol(id).unwrap_or_else(|e| {
                            if error.is_none() {
                                error = Some(e);
                            }
                            id
                        })
                    });
                    if let Some(error) = error {
                        return Err(error.into_entry_error(false));
                    }
                    changed |= mapped != *ty;
                    *ty = mapped;
                }
                for capture in captures {
                    changed |= self.value_for_entry(capture, on_typed)?;
                }
                if let Some(heap) = objects {
                    heap.rebase_values(|value| {
                        let mapped = self.value_for_entry(value, on_typed)?;
                        changed |= mapped;
                        Ok::<bool, EntryGlobalsError>(mapped)
                    })?;
                }
            }
            Value::Optional(Some(value)) => changed = self.value_for_entry(value, on_typed)?,
            Value::Map(values) => {
                for value in values.values_mut() {
                    changed |= self.value_for_entry(value, on_typed)?;
                }
            }
            Value::List(values) | Value::Tuple(values) => {
                for value in values {
                    changed |= self.value_for_entry(value, on_typed)?;
                }
            }
            Value::TextTemplate(template) => {
                for value in Arc::make_mut(&mut template.captures).values_mut() {
                    changed |= self.value_for_entry(value, on_typed)?;
                }
            }
            Value::Object(_)
            | Value::Unit
            | Value::Optional(None)
            | Value::Null
            | Value::Uninitialized
            | Value::Ellipsis
            | Value::Bool(_)
            | Value::Int(_)
            | Value::UInt(_)
            | Value::Number(_)
            | Value::Percent(_)
            | Value::Duration(_)
            | Value::String(_)
            | Value::Symbol(_)
            | Value::Selector(_)
            | Value::Module(_)
            | Value::Handle { .. }
            | Value::Task(_) => (),
        }
        Ok(changed)
    }
}
