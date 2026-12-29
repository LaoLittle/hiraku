//! Portable VM frame state and restoration.
use super::BYTECODE_VERSION;
use super::Bytecode;
use super::CallFrame;
use super::CodeLocation;
use super::Vm;
use super::VmError;
use super::VmStatus;
use super::type_binding_table;
use crate::Register;
use crate::RegisterFrame;
use crate::SymbolId;
use crate::runtime::Value;
use serde::Deserialize;
use serde::Serialize;
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VmSnapshot {
    pub bytecode_version: u16,
    #[serde(with = "type_binding_table")]
    pub type_bindings: BTreeMap<SymbolId, crate::ScriptType>,
    pub read_only_globals: Vec<u64>,
    /// Linked snapshots omit session values and identify their external layout.
    pub shared_globals: Option<[u8; 32]>,
    pub objects: crate::ObjectHeap,
    pub source_hash: u64,
    pub builtin_manifest_hash: u64,
    pub pc: usize,
    pub registers: Vec<Value>,
    pub locals: Vec<Value>,
    pub globals: Vec<Value>,
    pub waiting_destination: Option<Register>,
    pub status: VmStatus,
    pub location: CodeLocation,
    pub call_stack: Vec<CallFrameSnapshot>,
}

impl VmSnapshot {
    pub fn frame_slots(&self) -> usize {
        self.call_stack.iter().fold(self.registers.len().saturating_add(self.locals.len()).saturating_add(self.globals.len()),
            |count, frame| count.saturating_add(frame.registers.len()).saturating_add(frame.locals.len()))
    }
    pub fn admitted_bytes(&self) -> Result<usize, VmError> {
        let roots = crate::objects::graph::admit_roots_work(self.object_roots())?.bytes;
        let types = crate::objects::graph::admit_types(self.type_bindings.values()
            .chain(self.call_stack.iter().flat_map(|frame| frame.type_bindings.values())))?.1;
        let total = self.objects.value_bytes().saturating_add(roots).saturating_add(types);
        if total > crate::limits::MAX_VALUE_BYTES { return Err(crate::objects::graph::budget_error()); }
        Ok(total)
    }

    pub(crate) fn admit_owned(&mut self) -> Result<(), VmError> {
        let admission = self.admitted_bytes();
        if let Err(error) = admission {
            for values in [&mut self.registers, &mut self.locals, &mut self.globals] {
                for value in std::mem::take(values) { crate::objects::graph::discard(value); }
            }
            for ty in std::mem::take(&mut self.type_bindings).into_values() { crate::hir::discard_script_type(ty); }
            for frame in &mut self.call_stack {
                for value in std::mem::take(&mut frame.registers).into_iter().chain(std::mem::take(&mut frame.locals)) {
                    crate::objects::graph::discard(value);
                }
                for ty in std::mem::take(&mut frame.type_bindings).into_values() { crate::hir::discard_script_type(ty); }
            }
            return Err(error);
        }
        Ok(())
    }

    /// Values owned by execution frames, excluding the separately stored heap.
    pub fn object_roots(&self) -> impl Iterator<Item = &Value> {
        self.registers
            .iter()
            .chain(&self.locals)
            .chain(&self.globals)
            .chain(
                self.call_stack
                    .iter()
                    .flat_map(|frame| frame.registers.iter().chain(&frame.locals)),
            )
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CallFrameSnapshot {
    #[serde(with = "type_binding_table")]
    pub type_bindings: BTreeMap<SymbolId, crate::ScriptType>,
    pub location: CodeLocation,
    pub pc: usize,
    pub registers: Vec<Value>,
    pub locals: Vec<Value>,
    pub destination: Register,
}

impl Vm {
    pub fn snapshot(&self) -> VmSnapshot {
        VmSnapshot {
            bytecode_version: self.bytecode.version,
            type_bindings: self.type_bindings.clone(),
            read_only_globals: if self.shared_globals {
                Vec::new()
            } else {
                self.globals.read_only.clone()
            },
            shared_globals: self.shared_globals.then(|| {
                self.bytecode
                    .global_layout
                    .as_ref()
                    .expect("linked layout")
                    .identity()
            }),
            objects: self.objects.clone(),
            source_hash: self.bytecode.source_hash,
            builtin_manifest_hash: self.bytecode.builtin_manifest_hash,
            pc: self.pc,
            registers: self.registers.values().collect(),
            locals: self.locals.values().collect(),
            globals: if self.shared_globals {
                Vec::new()
            } else {
                self.globals.values().collect()
            },
            waiting_destination: self.waiting_destination,
            status: self.status,
            location: self.location,
            call_stack: self.call_stack.iter().map(CallFrame::snapshot).collect(),
        }
    }

    pub fn restore(
        bytecode: impl Into<Arc<Bytecode>>,
        snapshot: VmSnapshot,
    ) -> Result<Self, VmError> {
        Self::restore_inner(bytecode.into(), snapshot, None)
    }

    /// Restore a detached linked frame. Its global values and object heap must
    /// both be supplied by the same session before executing any instruction.
    pub fn restore_with_shared_state(
        bytecode: impl Into<Arc<Bytecode>>,
        snapshot: VmSnapshot,
        objects: &crate::ObjectHeap,
        globals: &crate::GlobalFrame,
    ) -> Result<Self, VmError> {
        Self::restore_inner(bytecode.into(), snapshot, Some((objects, globals)))
    }

    fn restore_inner(
        bytecode: Arc<Bytecode>,
        mut snapshot: VmSnapshot,
        shared: Option<(&crate::ObjectHeap, &crate::GlobalFrame)>,
    ) -> Result<Self, VmError> {
        snapshot.admit_owned()?;
        if let Some((objects, globals)) = shared {
            if snapshot.admitted_bytes()?.saturating_add(objects.value_bytes()).saturating_add(globals.value_bytes()) > crate::limits::MAX_VALUE_BYTES {
                return Err(crate::objects::graph::budget_error());
            }
        }
        if shared.is_some() && snapshot.objects.live_objects() != 0 {
            return Err(VmError::InvalidSnapshot("shared frame contains a private object heap".into()));
        }
        crate::SharedStrings::default().prepare(&bytecode.strings, &bytecode.symbols);
        if bytecode.version != BYTECODE_VERSION {
            return Err(VmError::UnsupportedBytecode(bytecode.version));
        }
        if snapshot.bytecode_version != bytecode.version {
            return Err(VmError::UnsupportedBytecode(snapshot.bytecode_version));
        }
        if bytecode.source_hash != snapshot.source_hash {
            return Err(VmError::SourceHashMismatch);
        }
        if bytecode.builtin_manifest_hash != snapshot.builtin_manifest_hash {
            return Err(VmError::BuiltinManifestMismatch);
        }
        crate::snapshot_validation::validate(&bytecode, &snapshot)?;
        let globals = match (shared, &bytecode.global_layout, snapshot.shared_globals) {
            (Some((objects, globals)), Some(layout), Some(identity))
                if identity == layout.identity() && globals.matches(layout) =>
            {
                objects.validate_roots(snapshot.object_roots())?;
                crate::GlobalFrame::detached()
            }
            (None, _, None) => {
                snapshot.objects.validate_roots(snapshot.object_roots())?;
                let layout = bytecode
                    .global_layout
                    .clone()
                    .unwrap_or_else(|| crate::GlobalLayout::standalone(&bytecode));
                crate::GlobalFrame::restore(
                    layout.clone(),
                    crate::GlobalFrameSnapshot {
                        layout: layout.identity(),
                        values: std::mem::take(&mut snapshot.globals),
                        read_only: std::mem::take(&mut snapshot.read_only_globals),
                        extra_names: Vec::new(),
                        initialized_modules: Default::default(),
                        dormant_metadata: None,
                    },
                    &snapshot.objects,
                )?
            }
            _ => {
                return Err(VmError::InvalidSnapshot(
                    "shared/standalone global ownership mismatch".into(),
                ));
            }
        };
        let type_bytes = crate::objects::graph::admit_types(snapshot.type_bindings.values())?.1;
        let call_stack = snapshot.call_stack.into_iter().map(CallFrame::restore).collect::<Result<Vec<_>, _>>()?;
        let suspended_slots = call_stack.iter().map(|frame| frame.registers.len() + frame.locals.len()).sum();
        let suspended_bytes = call_stack.iter().map(|frame| frame.registers.value_bytes() + frame.locals.value_bytes() + frame.type_bytes).sum();
        let registers = RegisterFrame::from_values(snapshot.registers, Default::default())?;
        Ok(Self {
            module: None,
            linked_modules: Default::default(),
            outer_frame_depth: 0,
            outer_frame_slots: 0,
            suspended_slots,
            suspended_bytes,
            outer_value_bytes: 0,
            type_bytes,
            bytecode,
            type_bindings: snapshot.type_bindings,
            pc: snapshot.pc,
            registers,
            locals: RegisterFrame::from_values(snapshot.locals, Default::default())?,
            globals,
            shared_globals: shared.is_some(),
            waiting_destination: snapshot.waiting_destination,
            status: snapshot.status,
            location: snapshot.location,
            call_stack,
            objects: snapshot.objects,
        })
    }
}
