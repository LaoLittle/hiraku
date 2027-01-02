//! Portable entry-global export and conservative cross-version migration.
//!
//! Ordinary [`GlobalFrame::restore`] requires an exact [`GlobalLayout`] match.
//! Entry-global migration instead records stable canonical names, compiler
//! global declaration schemas, nominal layouts, and module/symbol coordinates
//! so a saved entry baseline can be imported safely into an updated script
//! build without retaining the old executable.
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};

use super::transfer::{CoordinateError, CoordinateSource, Coordinates};
use super::{GlobalFrame, GlobalFrameSnapshot, GlobalLayout};
use crate::limits::{MAX_GRAPH_VALUES, MAX_TYPE_WORK, MAX_VALUE_BYTES, MAX_VALUE_DEPTH};
use crate::{
    Instruction, LinkedModule, LinkedProgram, ObjectHeap, ObjectId, ScriptType, SymbolId,
    SymbolManifest, Value, VmError,
};

/// Ownership of a global declaration at export time.
///
/// Used during entry import to distinguish a global that was genuinely removed
/// from a present module (omit cleanly) from a global whose owning module is
/// absent from a narrower link closure (preserve as dormant session data).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum EntryGlobalOwner {
    /// Declared in a named library module (e.g. `"characters"`).
    NamedModule(String),
    /// Declared in an unnamed entry script identified by its logical source path.
    ScriptPath(String),
    /// Declared in an unnamed standalone script without debug source metadata.
    UnnamedEntry,
    /// Provided by the embedding host's [`crate::BuiltinManifest`].
    Embedding,
}

/// Compact schema metadata for one canonical global slot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryGlobalSchema {
    pub ty: ScriptType,
    pub mutable: bool,
    pub owners: BTreeSet<EntryGlobalOwner>,
}

/// Portable compiler/linker declaration schema for an entry-global baseline.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntrySchema {
    /// Declared schema keyed by stable canonical global name.
    pub globals: BTreeMap<String, EntryGlobalSchema>,
    /// Nominal struct/enum definitions keyed by execution [`SymbolId`] in
    /// [`EntryCoordinates::symbols`], used to catch layout drift even inside
    /// `Any` or dormant values.
    #[serde(with = "symbol_type_table")]
    pub nominal_types: BTreeMap<SymbolId, ScriptType>,
}

/// Saved coordinate identity for one module in the source [`LinkedProgram`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryModuleCoordinate {
    pub name: Option<String>,
    pub source_path: Option<String>,
    pub source_hash: u64,
    /// Canonical hash of all module bytecode (entry, functions, regions) with
    /// symbols, strings, and global slots normalized to canonical names.
    pub code_hash: [u8; 32],
    /// Canonical hash of top-level module initializer instructions only.
    pub init_code_hash: [u8; 32],
    /// Private nominal `(canonical_execution_symbol, local_declaration_name)`.
    pub private_nominals: Vec<(SymbolId, String)>,
    /// Cross-module script function targets `(caller_symbol, defining_module_index, defining_symbol)`
    /// resolved from this module's execution call table, so `Value::Function`
    /// ownership is checked against the actual defining module rather than the
    /// reference site.
    pub function_targets: Vec<(SymbolId, u32, SymbolId)>,
    /// Dependency library names in initialization order (excluding self).
    pub initialization_dependencies: Vec<String>,
}

/// Saved symbol and module coordinate table enabling entry import without
/// retaining the original [`LinkedProgram`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryCoordinates {
    pub symbols: SymbolManifest,
    pub modules: Vec<EntryModuleCoordinate>,
}

/// Compact schema and coordinate metadata retained on a [`GlobalFrame`] for
/// dormant modules and globals absent from the currently linked program.
///
/// Carried across narrowing imports, [`GlobalFrame::transfer_to`], and
/// [`GlobalFrame::snapshot`]/[`GlobalFrame::restore`] so re-exporting and
/// later reactivating a dormant module still enforces mutability,
/// declared-type, nominal-layout, and `init_code_hash` safety checks.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DormantEntryMetadata {
    pub symbols: SymbolManifest,
    pub globals: BTreeMap<String, EntryGlobalSchema>,
    #[serde(with = "symbol_type_table")]
    pub nominal_types: BTreeMap<SymbolId, ScriptType>,
    pub modules: Vec<EntryModuleCoordinate>,
    /// Previously initialized dormant libraries absent from the current link
    /// closure (distinct from uninitialized modules retained only as
    /// coordinate owners or `function_targets` targets).
    #[serde(default)]
    pub initialized_modules: BTreeSet<String>,
}

impl DormantEntryMetadata {
    pub(crate) fn validate_budget(&self) -> Result<(), VmError> {
        if self.globals.len() > MAX_GRAPH_VALUES
            || self.nominal_types.len() > MAX_GRAPH_VALUES
            || self.modules.len() > MAX_GRAPH_VALUES
            || self.initialized_modules.len() > MAX_GRAPH_VALUES
            || self.symbols.symbols().len() > MAX_GRAPH_VALUES
        {
            return Err(VmError::ResourceLimit("dormant metadata budget exhausted"));
        }
        Ok(())
    }
}

/// Portable entry-global baseline snapshot for safe cross-version migration.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EntryGlobals {
    pub frame: GlobalFrameSnapshot,
    /// Canonical names for the old linked prefix, aligned with the prefix of
    /// `frame.values` (followed by `frame.extra_names`).
    pub slot_names: Vec<String>,
    /// Previously initialized libraries absent from the source link closure.
    pub dormant_modules: BTreeSet<String>,
    pub schema: EntrySchema,
    pub coordinates: EntryCoordinates,
}

impl EntryGlobals {
    /// Object roots belonging to this saved entry baseline.
    pub fn object_roots(&self) -> impl Iterator<Item = &Value> {
        self.frame.object_roots()
    }
}

/// Result of a validated conservative entry-global import.
#[derive(Clone, Debug)]
pub struct ImportedEntryGlobals {
    pub frame: GlobalFrame,
    pub objects: ObjectHeap,
    pub dormant_modules: BTreeSet<String>,
}

/// Typed rejection reasons for conservative entry-global export and import.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EntryGlobalsError {
    /// Destination closure lacks a module or symbol required by a retained value;
    /// the host may retry with a wider link closure before falling back.
    NeedsWiderProgram { detail: String },
    /// A global's declared type changed incompatibly.
    IncompatibleType { name: String, detail: String },
    /// A struct, enum, or record layout changed incompatibly.
    IncompatibleLayout { name: String, detail: String },
    /// A global's declared mutability (`global let` vs `global var`) changed.
    IncompatibleMutability {
        name: String,
        previous_mutable: bool,
        current_mutable: bool,
    },
    /// A retained private nominal's owning module changed or removed the type.
    IncompatiblePrivateNominal { module: String, declaration: String },
    /// A retained function or closure belongs to a module whose code changed.
    IncompatibleCallableOwner { module: String },
    /// A runtime value does not satisfy the destination global's declared type.
    ValueTypeMismatch { name: String },
    /// A previously initialized library now requires unsafe reinitialization.
    UnsafeModuleReinitialization { module: String, reason: String },
    /// Malformed snapshot metadata or layout inconsistency.
    InvalidSnapshot(String),
    /// Underlying VM or heap error.
    Vm(VmError),
}

impl EntryGlobalsError {
    /// Returns `true` when retrying with a wider linked program closure (such as
    /// including additional libraries or scripts) may satisfy the missing symbol
    /// or module coordinate.
    pub fn needs_wider_program(&self) -> bool {
        matches!(self, Self::NeedsWiderProgram { .. })
    }
}

impl From<VmError> for EntryGlobalsError {
    fn from(error: VmError) -> Self {
        Self::Vm(error)
    }
}

impl fmt::Display for EntryGlobalsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NeedsWiderProgram { detail } => {
                write!(f, "entry globals require a wider program closure: {detail}")
            }
            Self::IncompatibleType { name, detail } => {
                write!(f, "incompatible global type for `{name}`: {detail}")
            }
            Self::IncompatibleLayout { name, detail } => {
                write!(f, "incompatible layout for `{name}`: {detail}")
            }
            Self::IncompatibleMutability {
                name,
                previous_mutable,
                current_mutable,
            } => write!(
                f,
                "incompatible mutability for global `{name}` (was mutable={previous_mutable}, now mutable={current_mutable})"
            ),
            Self::IncompatiblePrivateNominal {
                module,
                declaration,
            } => {
                if declaration.is_empty() {
                    write!(
                        f,
                        "private nominal owner `{module}` changed incompatibly"
                    )
                } else {
                    write!(
                        f,
                        "private nominal `{declaration}` owned by `{module}` changed incompatibly"
                    )
                }
            }
            Self::IncompatibleCallableOwner { module } => {
                write!(
                    f,
                    "retained callable belongs to module `{module}` whose code changed"
                )
            }
            Self::ValueTypeMismatch { name } => {
                write!(
                    f,
                    "saved runtime value for global `{name}` does not match its destination type"
                )
            }
            Self::UnsafeModuleReinitialization { module, reason } => {
                write!(
                    f,
                    "initialized module `{module}` requires unsafe reinitialization: {reason}"
                )
            }
            Self::InvalidSnapshot(message) => {
                write!(f, "invalid entry-globals snapshot: {message}")
            }
            Self::Vm(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for EntryGlobalsError {}

impl GlobalFrame {
    /// Export a portable entry-global baseline together with compiler/linker
    /// declaration schema and module/symbol coordinates so it can later be
    /// conservatively imported without retaining `program`.
    pub fn export_entry(
        &self,
        program: &LinkedProgram,
        dormant_modules: BTreeSet<String>,
    ) -> Result<EntryGlobals, EntryGlobalsError> {
        if !self.matches(&program.globals) {
            return Err(EntryGlobalsError::InvalidSnapshot(
                "global frame layout does not match source program".into(),
            ));
        }
        for name in &dormant_modules {
            if self.initialized_modules.contains(name)
                || program
                    .modules
                    .iter()
                    .any(|module| module.name.as_deref() == Some(name.as_str()))
            {
                return Err(EntryGlobalsError::InvalidSnapshot(format!(
                    "linked or active module `{name}` cannot be dormant"
                )));
            }
        }
        let slot_names = program.globals.names.clone();
        let mut schema = build_entry_schema(program);
        let mut coordinates = build_entry_coordinates(program);
        if let Some(dormant) = &self.dormant_metadata {
            merge_dormant_metadata(
                dormant,
                &self.extra_slots,
                &dormant_modules,
                &mut schema,
                &mut coordinates,
            )?;
        }
        let mut frame = self.snapshot();
        frame.dormant_metadata = None;
        Ok(EntryGlobals {
            frame,
            slot_names,
            dormant_modules,
            schema,
            coordinates,
        })
    }

    /// Conservatively import a saved entry-global baseline into `destination`.
    ///
    /// Preserves shared [`ObjectHeap`] alias identity, `read_only` flags,
    /// compatible public/private nominals, native handles/tasks, and dormant
    /// session data. Any incompatible scalar/struct/enum/mutability/callable
    /// change or unsafe library reinitialization returns a typed
    /// [`EntryGlobalsError`] instead of silently resetting global values.
    pub fn import_entry(
        entry: &EntryGlobals,
        objects: &ObjectHeap,
        destination: &LinkedProgram,
    ) -> Result<ImportedEntryGlobals, EntryGlobalsError> {
        validate_entry_structure(entry, objects)?;

        let dest_schema = build_entry_schema(destination);
        let dest_context = DestinationContext::new(destination);

        enum Surviving<'a> {
            Mapped {
                name: &'a str,
                dest_slot: u32,
                value: Value,
                readonly: bool,
                old_schema: Option<&'a EntryGlobalSchema>,
            },
            Dormant {
                name: &'a str,
                value: Value,
                readonly: bool,
            },
        }

        impl Surviving<'_> {
            fn value(&self) -> &Value {
                match self {
                    Self::Mapped { value, .. } | Self::Dormant { value, .. } => value,
                }
            }
        }

        let mut surviving = Vec::new();
        let all_names = entry
            .slot_names
            .iter()
            .chain(entry.frame.extra_names.iter())
            .map(String::as_str);

        for (index, (name, value)) in all_names.zip(entry.frame.values.iter()).enumerate() {
            let readonly = bit_is_set(&entry.frame.read_only, index);
            if *value == Value::Uninitialized && !readonly {
                continue;
            }
            if let Some(dest_slot) = destination.globals.slot(name) {
                surviving.push(Surviving::Mapped {
                    name,
                    dest_slot,
                    value: value.clone(),
                    readonly,
                    old_schema: entry.schema.globals.get(name),
                });
            } else {
                let old_schema = entry.schema.globals.get(name);
                let genuinely_removed = old_schema.is_some_and(|schema| {
                    !schema.owners.is_empty()
                        && schema
                            .owners
                            .iter()
                            .all(|owner| dest_context.owner_present(owner))
                });
                if !genuinely_removed {
                    surviving.push(Surviving::Dormant {
                        name,
                        value: value.clone(),
                        readonly,
                    });
                }
            }
        }

        let mut coordinates = Coordinates::new(CoordinateSource::Saved(&entry.coordinates), destination);

        // Validate declared schema compatibility for every mapped global before
        // rebasing heap coordinates.
        for item in &surviving {
            let Surviving::Mapped {
                name,
                old_schema: Some(old_decl),
                ..
            } = item
            else {
                continue;
            };
            let Some(new_decl) = dest_schema.globals.get(*name) else {
                continue;
            };
            if old_decl.mutable != new_decl.mutable {
                return Err(EntryGlobalsError::IncompatibleMutability {
                    name: (*name).to_owned(),
                    previous_mutable: old_decl.mutable,
                    current_mutable: new_decl.mutable,
                });
            }
            check_declared_type_compatible(
                name,
                &old_decl.ty,
                &new_decl.ty,
                &mut coordinates,
                destination,
                0,
            )?;
        }

        // Collect the candidate heap against only surviving roots so objects
        // belonging solely to genuinely removed globals cannot spuriously fail
        // coordinate rebasing.
        let mut heap = objects.clone();
        heap.collect_with_roots(|visit| {
            for item in &surviving {
                item.value().visit_object_roots(visit)?;
            }
            Ok(())
        })?;

        let mut checked_nominals = BTreeSet::<(SymbolId, SymbolId)>::new();
        let mut check_typed_nominal =
            |coords: &mut Coordinates<'_>, old_id: SymbolId, new_id: SymbolId| -> Result<(), EntryGlobalsError> {
                if !checked_nominals.insert((old_id, new_id)) {
                    return Ok(());
                }
                let nominal_name = destination
                    .modules
                    .first()
                    .and_then(|module| module.execution_bytecode().symbols.resolve(new_id))
                    .unwrap_or("<nominal>");
                let Some(old_ty) = entry.schema.nominal_types.get(&old_id) else {
                    return Err(EntryGlobalsError::IncompatibleLayout {
                        name: nominal_name.to_owned(),
                        detail: format!(
                            "saved snapshot lacks nominal layout schema for `{nominal_name}`"
                        ),
                    });
                };
                let Some(new_ty) = dest_schema.nominal_types.get(&new_id) else {
                    return Err(EntryGlobalsError::IncompatibleLayout {
                        name: nominal_name.to_owned(),
                        detail: format!(
                            "destination program lacks nominal layout schema for `{nominal_name}`"
                        ),
                    });
                };
                check_declared_type_compatible(
                    nominal_name,
                    old_ty,
                    new_ty,
                    coords,
                    destination,
                    0,
                )
            };

        heap.rebase_values(|value| {
            coordinates.value_for_entry(value, &mut check_typed_nominal)
        })?;

        let mut frame = GlobalFrame::new(destination.globals.clone());
        for item in surviving {
            match item {
                Surviving::Mapped {
                    name,
                    dest_slot,
                    mut value,
                    readonly,
                    ..
                } => {
                    coordinates.value_for_entry(&mut value, &mut check_typed_nominal)?;
                    if value != Value::Uninitialized
                        && let Some(new_decl) = dest_schema.globals.get(name)
                        && !value_matches_type(&value, &new_decl.ty, &heap, &dest_schema.nominal_types)?
                    {
                        return Err(EntryGlobalsError::ValueTypeMismatch {
                            name: name.to_owned(),
                        });
                    }
                    frame.slots.set(dest_slot as usize, value)?;
                    if readonly {
                        frame.read_only[dest_slot as usize / 64] |= 1 << (dest_slot % 64);
                    }
                }
                Surviving::Dormant {
                    name,
                    mut value,
                    readonly,
                } => {
                    coordinates.value_for_entry(&mut value, &mut check_typed_nominal)?;
                    let slot = u32::try_from(frame.slots.len())
                        .map_err(|_| VmError::FrameShapeMismatch)?;
                    frame.slots.push(value)?;
                    frame.extra_names.push(name.to_owned());
                    frame.extra_slots.insert(name.to_owned(), slot);
                    frame.read_only.resize(frame.slots.len().div_ceil(64), 0);
                    if readonly {
                        frame.read_only[slot as usize / 64] |= 1 << (slot % 64);
                    }
                }
            }
        }

        // Partition previously initialized libraries into active (present in
        // destination) and dormant (absent from destination).
        let (active, dormant): (BTreeSet<String>, BTreeSet<String>) = entry
            .frame
            .initialized_modules
            .iter()
            .chain(entry.dormant_modules.iter())
            .cloned()
            .partition(|name| dest_context.named_modules.contains(name.as_str()));

        validate_active_initialized_modules(&active, &frame, entry, destination)?;
        frame.set_initialized_modules(active);
        frame.validate_initialized_modules(destination).map_err(|error| match error {
            VmError::InvalidSnapshot(reason) => EntryGlobalsError::UnsafeModuleReinitialization {
                module: String::new(),
                reason,
            },
            other => EntryGlobalsError::Vm(other),
        })?;

        let dormant_global_names: BTreeSet<String> = frame.extra_names.iter().cloned().collect();
        frame.dormant_metadata = extract_dormant_metadata(
            &entry.coordinates.symbols,
            &entry.schema,
            &entry.coordinates.modules,
            &dormant_global_names,
            &dormant,
            destination,
        );

        frame.freeze_pending = true;
        frame.freeze_read_only(&mut heap)?;

        if frame.value_bytes().saturating_add(heap.value_bytes()) > MAX_VALUE_BYTES {
            return Err(EntryGlobalsError::Vm(crate::objects::graph::budget_error()));
        }
        let roots: Vec<Value> = frame.values().collect();
        heap.validate_roots(&roots)?;

        Ok(ImportedEntryGlobals {
            frame,
            objects: heap,
            dormant_modules: dormant,
        })
    }
}

fn bit_is_set(bits: &[u64], index: usize) -> bool {
    bits.get(index / 64)
        .is_some_and(|word| word & (1 << (index % 64)) != 0)
}

fn validate_entry_structure(
    entry: &EntryGlobals,
    objects: &ObjectHeap,
) -> Result<(), EntryGlobalsError> {
    let count = entry.frame.values.len();
    if count > MAX_GRAPH_VALUES
        || entry.slot_names.len() > MAX_GRAPH_VALUES
        || entry.frame.extra_names.len() > MAX_GRAPH_VALUES
        || count > 1_048_576
    {
        return Err(EntryGlobalsError::Vm(VmError::ResourceLimit(
            "global slot budget exhausted",
        )));
    }
    if entry
        .slot_names
        .len()
        .checked_add(entry.frame.extra_names.len())
        != Some(count)
    {
        return Err(EntryGlobalsError::InvalidSnapshot(
            "entry slot_names and extra_names do not match value count".into(),
        ));
    }
    if entry.frame.read_only.len() != count.div_ceil(64)
        || (!count.is_multiple_of(64)
            && entry
                .frame
                .read_only
                .last()
                .is_some_and(|bits| bits >> (count % 64) != 0))
    {
        return Err(EntryGlobalsError::InvalidSnapshot(
            "entry readonly bitset mismatch".into(),
        ));
    }
    let mut seen = BTreeSet::new();
    for name in entry
        .slot_names
        .iter()
        .chain(entry.frame.extra_names.iter())
    {
        if !seen.insert(name.as_str()) {
            return Err(EntryGlobalsError::InvalidSnapshot(format!(
                "duplicate global name `{name}` in entry snapshot"
            )));
        }
    }
    let expected_layout = GlobalLayout::from_names(entry.slot_names.iter().cloned()).identity();
    if entry.frame.layout != expected_layout {
        return Err(EntryGlobalsError::InvalidSnapshot(
            "entry slot_names do not match global frame layout identity".into(),
        ));
    }
    if entry
        .frame
        .initialized_modules
        .iter()
        .any(|name| entry.dormant_modules.contains(name))
    {
        return Err(EntryGlobalsError::InvalidSnapshot(
            "entry snapshot marks a module as both initialized and dormant".into(),
        ));
    }
    crate::objects::graph::admit_roots(entry.frame.values.iter())?;
    objects.validate_roots(&entry.frame.values)?;
    Ok(())
}

struct DestinationContext<'a> {
    named_modules: BTreeSet<&'a str>,
    script_paths: BTreeSet<&'a str>,
    has_unnamed_pathless: bool,
}

impl<'a> DestinationContext<'a> {
    fn new(destination: &'a LinkedProgram) -> Self {
        let mut named_modules = BTreeSet::new();
        let mut script_paths = BTreeSet::new();
        let mut has_unnamed_pathless = false;
        for module in destination.modules.iter() {
            if let Some(name) = module.name.as_deref() {
                named_modules.insert(name);
            } else if let Some(source) = module.bytecode.debug.source.as_ref() {
                script_paths.insert(source.path.as_str());
            } else {
                has_unnamed_pathless = true;
            }
        }
        Self {
            named_modules,
            script_paths,
            has_unnamed_pathless,
        }
    }

    fn owner_present(&self, owner: &EntryGlobalOwner) -> bool {
        match owner {
            EntryGlobalOwner::NamedModule(name) => self.named_modules.contains(name.as_str()),
            EntryGlobalOwner::ScriptPath(path) => self.script_paths.contains(path.as_str()),
            EntryGlobalOwner::UnnamedEntry => self.has_unnamed_pathless,
            EntryGlobalOwner::Embedding => true,
        }
    }
}

fn validate_active_initialized_modules(
    active: &BTreeSet<String>,
    frame: &GlobalFrame,
    entry: &EntryGlobals,
    destination: &LinkedProgram,
) -> Result<(), EntryGlobalsError> {
    for mod_name in active {
        let Some(dest_mod) = destination
            .modules
            .iter()
            .find(|module| module.name.as_deref() == Some(mod_name.as_str()))
        else {
            return Err(EntryGlobalsError::UnsafeModuleReinitialization {
                module: mod_name.clone(),
                reason: "initialized module missing from destination program".into(),
            });
        };

        // 1. Every initialization dependency must already be initialized
        //    (unless it is part of a mutual function-only cycle with `dest_mod`).
        for &dep_id in dest_mod.initialization_order() {
            let Some(dep_mod) = destination.modules.get(dep_id.0 as usize) else {
                return Err(EntryGlobalsError::UnsafeModuleReinitialization {
                    module: mod_name.clone(),
                    reason: "unknown initialization dependency".into(),
                });
            };
            let Some(dep_name) = dep_mod.name.as_deref() else {
                return Err(EntryGlobalsError::UnsafeModuleReinitialization {
                    module: mod_name.clone(),
                    reason: "script in library initialization order".into(),
                });
            };
            if !active.contains(dep_name) && !dep_mod.initialization_order().contains(&dest_mod.id) {
                return Err(EntryGlobalsError::UnsafeModuleReinitialization {
                    module: mod_name.clone(),
                    reason: format!("new or uninitialized dependency `{dep_name}`"),
                });
            }
        }

        // 2. Every global declared by this module (or stored by its top-level
        //    initializer under its namespace) must already be initialized;
        //    otherwise skipping its initializer would leave a new global unset.
        let exec_code = dest_mod.execution_bytecode();
        for decl in &exec_code.global_declarations {
            if !decl.declared {
                continue;
            }
            let Some(global_name) = exec_code.symbols.resolve(decl.name) else {
                continue;
            };
            let Some(slot) = destination.globals.slot(global_name) else {
                continue;
            };
            if frame.slots.is_initialized(slot as usize) != Some(true) {
                return Err(EntryGlobalsError::UnsafeModuleReinitialization {
                    module: mod_name.clone(),
                    reason: format!(
                        "module declares uninitialized global `{global_name}` whose initializer would be skipped"
                    ),
                });
            }
        }
        for instruction in &dest_mod.bytecode.instructions {
            let Instruction::StoreGlobal { global, .. } = instruction else {
                continue;
            };
            let Some(global_name) = dest_mod.bytecode.global_name(*global) else {
                return Err(EntryGlobalsError::Vm(VmError::InvalidGlobal(*global)));
            };
            if global_name
                .strip_prefix(mod_name.as_str())
                .is_some_and(|tail| tail.starts_with('.'))
                && frame.slots.is_initialized(*global as usize) != Some(true)
            {
                return Err(EntryGlobalsError::UnsafeModuleReinitialization {
                    module: mod_name.clone(),
                    reason: format!(
                        "module initializer stores to uninitialized global `{global_name}`"
                    ),
                });
            }
        }

        // 3. If the module's top-level initializer bytecode changed (or lacks a
        //    saved coordinate identity), permit skipping it only if we can
        //    prove the top-level initializer is a no-op given the
        //    already-initialized globals (e.g. only reordered/removed globals).
        let init_unchanged = entry
            .coordinates
            .modules
            .iter()
            .find(|module| module.name.as_deref() == Some(mod_name.as_str()))
            .is_some_and(|old_mod| old_mod.init_code_hash == module_init_code_hash(dest_mod));
        if !init_unchanged && !module_init_is_noop_when_globals_initialized(dest_mod, frame) {
            return Err(EntryGlobalsError::UnsafeModuleReinitialization {
                module: mod_name.clone(),
                reason: "module top-level initializer changed and cannot be safely skipped".into(),
            });
        }
    }
    Ok(())
}

/// Proves that executing `module`'s top-level initializer against `frame` would
/// only check `GlobalInitialized` guards for already-initialized globals and
/// immediately return `Unit` with zero side effects.
fn module_init_is_noop_when_globals_initialized(
    module: &LinkedModule,
    frame: &GlobalFrame,
) -> bool {
    let instructions = &module.bytecode.instructions;
    let mut visited = BTreeSet::new();
    let mut pc = 0usize;
    while let Some(instruction) = instructions.get(pc) {
        if !visited.insert(pc) {
            return false;
        }
        match instruction {
            Instruction::GlobalInitialized { dst, global } => {
                let Some(Instruction::Branch {
                    condition,
                    then_target,
                    ..
                }) = instructions.get(pc + 1)
                else {
                    return false;
                };
                if condition != dst {
                    return false;
                }
                if frame.slots.is_initialized(*global as usize) != Some(true) {
                    return false;
                }
                pc = *then_target;
            }
            Instruction::Jump(target) => {
                pc = *target;
            }
            Instruction::Constant {
                value: crate::Constant::Unit,
                ..
            } => {
                pc += 1;
            }
            Instruction::Return(_) | Instruction::Halt => {
                return true;
            }
            _ => return false,
        }
    }
    true
}

fn build_entry_schema(program: &LinkedProgram) -> EntrySchema {
    let mut globals = BTreeMap::<String, EntryGlobalSchema>::new();
    let mut nominal_types = BTreeMap::<SymbolId, ScriptType>::new();
    let mut authoritative = BTreeSet::<String>::new();

    // Register every template before any field or signature can introduce
    // a concrete instantiation from another module.
    let mut declarations = Vec::new();
    for module in program.modules.iter() {
        let code = module.execution_bytecode();
        for ty in &code.nominal_types {
            if !code.nominal_type_symbols.is_empty() {
                let mut valid = true;
                crate::contract::map_type_symbols(ty, &mut |id| {
                    valid &= code.symbols.resolve(id).is_some();
                    id
                });
                if !valid {
                    continue;
                }
            }
            declarations.push(ty);
        }
    }

    let mut native_declarations = Vec::new();
    if let Some(first_symbols) = program
        .modules
        .first()
        .map(|module| &module.execution_bytecode().symbols)
    {
        let map_manifest_type = |ty: &ScriptType| -> Option<ScriptType> {
            let mut missing = false;
            let mapped = crate::contract::map_type_symbols(ty, &mut |id| {
                program
                    .native_manifest
                    .symbols()
                    .resolve(id)
                    .and_then(|sym| first_symbols.find(sym))
                    .unwrap_or_else(|| {
                        missing = true;
                        id
                    })
            });
            (!missing).then_some(mapped)
        };
        for (manifest_id, ty) in program.native_manifest.foreign_nominals() {
            if let Some(name) = program.native_manifest.symbols().resolve(*manifest_id)
                && let Some(exec_id) = first_symbols.find(name)
                && let Some(mapped) = map_manifest_type(ty)
            {
                if matches!(mapped, ScriptType::Named(_)) {
                    nominal_types.entry(exec_id).or_insert(mapped);
                } else {
                    native_declarations.push(mapped);
                }
            }
        }
        program.native_manifest.visit_enum_schemas(|ty| {
            if let Some(mapped) = map_manifest_type(ty) {
                native_declarations.push(mapped);
            }
        });
    }

    declarations.extend(&native_declarations);
    for &ty in &declarations {
        if let ScriptType::Struct { name, .. } | ScriptType::Enum { name, .. } = ty {
            insert_nominal_schema(&mut nominal_types, *name, ty);
        }
    }
    for ty in declarations {
        collect_nominal_types(ty, &mut nominal_types);
    }

    for module in program.modules.iter() {
        let code = module.execution_bytecode();
        let module_owner = if let Some(name) = &module.name {
            EntryGlobalOwner::NamedModule(name.clone())
        } else if let Some(source) = &module.bytecode.debug.source {
            EntryGlobalOwner::ScriptPath(source.path.clone())
        } else {
            EntryGlobalOwner::UnnamedEntry
        };

        for decl in &code.global_declarations {
            collect_nominal_types(&decl.ty, &mut nominal_types);
            let Some(name) = code.symbols.resolve(decl.name) else {
                continue;
            };
            let owner = if decl.embedding_owned {
                Some(EntryGlobalOwner::Embedding)
            } else if decl.declared {
                Some(module_owner.clone())
            } else {
                None
            };
            let is_authoritative = decl.declared || decl.embedding_owned;
            match globals.get_mut(name) {
                Some(existing) => {
                    if let Some(owner) = owner {
                        existing.owners.insert(owner);
                    }
                    if is_authoritative && !authoritative.contains(name) {
                        existing.ty = decl.ty.clone();
                        existing.mutable = decl.mutable;
                        authoritative.insert(name.to_owned());
                    }
                }
                None => {
                    let mut owners = BTreeSet::new();
                    if let Some(owner) = owner {
                        owners.insert(owner);
                    }
                    if is_authoritative {
                        authoritative.insert(name.to_owned());
                    }
                    globals.insert(
                        name.to_owned(),
                        EntryGlobalSchema {
                            ty: decl.ty.clone(),
                            mutable: decl.mutable,
                            owners,
                        },
                    );
                }
            }
        }

        for signature in code
            .functions
            .iter()
            .map(|function| &function.signature)
            .chain(code.regions.iter().map(|region| &region.signature))
        {
            for ty in signature
                .receiver
                .iter()
                .chain(&signature.parameters)
                .chain(signature.variadic.iter())
                .chain(std::iter::once(&signature.result))
            {
                collect_nominal_types(ty, &mut nominal_types);
            }
        }
    }

    EntrySchema {
        globals,
        nominal_types,
    }
}

fn insert_nominal_schema(
    schemas: &mut BTreeMap<SymbolId, ScriptType>,
    name: SymbolId,
    ty: &ScriptType,
) {
    fn priority(ty: &ScriptType) -> (bool, bool) {
        let mut parameters = BTreeSet::new();
        let template = match ty {
            ScriptType::Struct { arguments, .. } | ScriptType::Enum { arguments, .. } => {
                !arguments.is_empty()
                    && arguments.iter().all(|arg| {
                        matches!(arg, ScriptType::TypeParameter(id) if parameters.insert(*id))
                    })
            }
            _ => false,
        };
        (template, ty.has_type_parameters())
    }

    if schemas
        .get(&name)
        .is_none_or(|existing| priority(ty) > priority(existing))
    {
        schemas.insert(name, ty.clone());
    }
}

fn collect_nominal_types(ty: &ScriptType, out: &mut BTreeMap<SymbolId, ScriptType>) {
    match ty {
        ScriptType::Struct {
            name,
            arguments,
            fields,
            ..
        } => {
            if !ty.has_type_parameters() {
                out.entry(*name).or_insert_with(|| ty.clone());
            }
            for child in arguments.iter().chain(fields.values()) {
                collect_nominal_types(child, out);
            }
        }
        ScriptType::Enum {
            name,
            arguments,
            variants,
        } => {
            if !ty.has_type_parameters() {
                out.entry(*name).or_insert_with(|| ty.clone());
            }
            for child in arguments.iter().chain(variants.values().flatten()) {
                collect_nominal_types(child, out);
            }
        }
        ScriptType::Callable {
            contexts,
            receiver,
            parameters,
            result,
        } => {
            for ctx in contexts {
                collect_nominal_types(ctx, out);
            }
            if let Some(receiver) = receiver {
                collect_nominal_types(receiver, out);
            }
            for param in parameters {
                collect_nominal_types(param, out);
            }
            collect_nominal_types(result, out);
        }
        ScriptType::Record(fields) | ScriptType::PartialRecord(fields) => {
            for field in fields.values() {
                collect_nominal_types(field, out);
            }
        }
        ScriptType::TupleOf(types) | ScriptType::Union(types) => {
            for item in types {
                collect_nominal_types(item, out);
            }
        }
        ScriptType::Optional(inner) | ScriptType::List(inner) => {
            collect_nominal_types(inner, out);
        }
        ScriptType::Map(key, value) => {
            collect_nominal_types(key, out);
            collect_nominal_types(value, out);
        }
        _ => {}
    }
}

fn build_entry_coordinates(program: &LinkedProgram) -> EntryCoordinates {
    let symbols = program
        .modules
        .first()
        .map(|module| module.execution_bytecode().symbols.clone())
        .unwrap_or_default();
    let modules = program
        .modules
        .iter()
        .map(|module| {
            let private_nominals = module
                .private_nominals
                .iter()
                .filter_map(|(local, canonical)| {
                    module
                        .bytecode
                        .symbols
                        .resolve(*local)
                        .map(|name| (*canonical, name.to_owned()))
                })
                .collect();
            let mut function_targets = Vec::new();
            let exec_code = module.execution_bytecode();
            for sym_idx in 0..exec_code.symbols.symbols().len() {
                let sym = SymbolId(sym_idx as u32);
                if exec_code.function_index(sym).is_some() {
                    continue;
                }
                if let Some(crate::LinkedFunction::Script {
                    module: target_mod,
                    function,
                }) = module.resolve_execution(sym)
                    && let Some(target_fn) = program
                        .modules
                        .get(target_mod.0 as usize)
                        .and_then(|target| {
                            target
                                .execution_bytecode()
                                .functions()
                                .get(function as usize)
                        })
                {
                    function_targets.push((sym, target_mod.0, target_fn.name));
                }
            }
            let initialization_dependencies = module
                .initialization_order()
                .iter()
                .filter(|&&dep_id| dep_id != module.id)
                .filter_map(|&dep_id| {
                    program
                        .modules
                        .get(dep_id.0 as usize)
                        .and_then(|dep| dep.name.clone())
                })
                .collect();
            EntryModuleCoordinate {
                name: module.name.clone(),
                source_path: module
                    .bytecode
                    .debug
                    .source
                    .as_ref()
                    .map(|source| source.path.clone()),
                source_hash: module.bytecode.source_hash,
                code_hash: module_code_hash(module),
                init_code_hash: module_init_code_hash(module),
                private_nominals,
                function_targets,
                initialization_dependencies,
            }
        })
        .collect();
    EntryCoordinates { symbols, modules }
}

fn check_declared_type_compatible(
    global_name: &str,
    old_ty: &ScriptType,
    new_ty: &ScriptType,
    coordinates: &mut Coordinates<'_>,
    destination: &LinkedProgram,
    depth: usize,
) -> Result<(), EntryGlobalsError> {
    if depth > MAX_VALUE_DEPTH {
        return Err(EntryGlobalsError::Vm(crate::objects::graph::budget_error()));
    }
    use ScriptType as T;
    match (old_ty, new_ty) {
        (T::Never, T::Never)
        | (T::Any, T::Any)
        | (T::Unit, T::Unit)
        | (T::Ellipsis, T::Ellipsis)
        | (T::Bool, T::Bool)
        | (T::Int, T::Int)
        | (T::UInt, T::UInt)
        | (T::Float, T::Float)
        | (T::Duration, T::Duration)
        | (T::String, T::String)
        | (T::TextTemplate, T::TextTemplate)
        | (T::Symbol, T::Symbol)
        | (T::Selector, T::Selector)
        | (T::Module, T::Module)
        | (T::Function, T::Function)
        | (T::Task, T::Task)
        | (T::Tuple, T::Tuple) => Ok(()),

        (T::TypeParameter(old_id), T::TypeParameter(new_id)) => {
            let old_name = coordinates.resolve_source_symbol(*old_id);
            let new_name = destination
                .modules
                .first()
                .and_then(|module| module.execution_bytecode().symbols.resolve(*new_id));
            if old_name.is_some() && old_name == new_name {
                Ok(())
            } else {
                Err(EntryGlobalsError::IncompatibleType {
                    name: global_name.to_owned(),
                    detail: "type parameter changed".into(),
                })
            }
        }

        (T::Named(old_id), T::Named(new_id)) => {
            check_nominal_symbol_compatible(
                global_name,
                *old_id,
                *new_id,
                coordinates,
                destination,
                false,
            )
        }

        (
            T::Struct {
                name: old_id,
                arguments: old_args,
                fields: old_fields,
                field_order: old_order,
            },
            T::Struct {
                name: new_id,
                arguments: new_args,
                fields: new_fields,
                field_order: new_order,
            },
        ) => {
            check_nominal_symbol_compatible(
                global_name,
                *old_id,
                *new_id,
                coordinates,
                destination,
                true,
            )?;
            if old_args.len() != new_args.len() {
                return Err(EntryGlobalsError::IncompatibleLayout {
                    name: global_name.to_owned(),
                    detail: "struct type argument arity changed".into(),
                });
            }
            for (old_arg, new_arg) in old_args.iter().zip(new_args) {
                check_declared_type_compatible(
                    global_name,
                    old_arg,
                    new_arg,
                    coordinates,
                    destination,
                    depth + 1,
                )?;
            }
            if old_fields.len() != new_fields.len() || old_order != new_order {
                return Err(EntryGlobalsError::IncompatibleLayout {
                    name: global_name.to_owned(),
                    detail: "struct fields or field order changed".into(),
                });
            }
            for (field_name, old_field_ty) in old_fields {
                let Some(new_field_ty) = new_fields.get(field_name) else {
                    return Err(EntryGlobalsError::IncompatibleLayout {
                        name: global_name.to_owned(),
                        detail: format!("struct field `{field_name}` was removed"),
                    });
                };
                check_declared_type_compatible(
                    global_name,
                    old_field_ty,
                    new_field_ty,
                    coordinates,
                    destination,
                    depth + 1,
                )
                .map_err(|error| match error {
                    EntryGlobalsError::IncompatibleType { detail, .. } => {
                        EntryGlobalsError::IncompatibleLayout {
                            name: global_name.to_owned(),
                            detail: format!("struct field `{field_name}` changed: {detail}"),
                        }
                    }
                    other => other,
                })?;
            }
            Ok(())
        }

        (
            T::Enum {
                name: old_id,
                arguments: old_args,
                variants: old_variants,
            },
            T::Enum {
                name: new_id,
                arguments: new_args,
                variants: new_variants,
            },
        ) => {
            check_nominal_symbol_compatible(
                global_name,
                *old_id,
                *new_id,
                coordinates,
                destination,
                true,
            )?;
            if old_args.len() != new_args.len() {
                return Err(EntryGlobalsError::IncompatibleLayout {
                    name: global_name.to_owned(),
                    detail: "enum type argument arity changed".into(),
                });
            }
            for (old_arg, new_arg) in old_args.iter().zip(new_args) {
                check_declared_type_compatible(
                    global_name,
                    old_arg,
                    new_arg,
                    coordinates,
                    destination,
                    depth + 1,
                )?;
            }
            for (variant_name, old_payload) in old_variants {
                let Some(new_payload) = new_variants.get(variant_name) else {
                    return Err(EntryGlobalsError::IncompatibleLayout {
                        name: global_name.to_owned(),
                        detail: format!("enum variant `{variant_name}` was removed"),
                    });
                };
                if old_payload.len() != new_payload.len() {
                    return Err(EntryGlobalsError::IncompatibleLayout {
                        name: global_name.to_owned(),
                        detail: format!("enum variant `{variant_name}` payload arity changed"),
                    });
                }
                for (old_item, new_item) in old_payload.iter().zip(new_payload) {
                    check_declared_type_compatible(
                        global_name,
                        old_item,
                        new_item,
                        coordinates,
                        destination,
                        depth + 1,
                    )
                    .map_err(|error| match error {
                        EntryGlobalsError::IncompatibleType { detail, .. } => {
                            EntryGlobalsError::IncompatibleLayout {
                                name: global_name.to_owned(),
                                detail: format!(
                                    "enum variant `{variant_name}` payload changed: {detail}"
                                ),
                            }
                        }
                        other => other,
                    })?;
                }
            }
            Ok(())
        }

        (T::Record(old_fields), T::Record(new_fields)) => {
            if old_fields.len() != new_fields.len() {
                return Err(EntryGlobalsError::IncompatibleLayout {
                    name: global_name.to_owned(),
                    detail: "record field set changed".into(),
                });
            }
            for (field_name, old_field_ty) in old_fields {
                let Some(new_field_ty) = new_fields.get(field_name) else {
                    return Err(EntryGlobalsError::IncompatibleLayout {
                        name: global_name.to_owned(),
                        detail: format!("record field `{field_name}` was removed"),
                    });
                };
                check_declared_type_compatible(
                    global_name,
                    old_field_ty,
                    new_field_ty,
                    coordinates,
                    destination,
                    depth + 1,
                )
                .map_err(|error| match error {
                    EntryGlobalsError::IncompatibleType { detail, .. } => {
                        EntryGlobalsError::IncompatibleLayout {
                            name: global_name.to_owned(),
                            detail: format!("record field `{field_name}` changed: {detail}"),
                        }
                    }
                    other => other,
                })?;
            }
            Ok(())
        }

        (T::PartialRecord(old_fields), T::PartialRecord(new_fields)) => {
            for (field_name, old_field_ty) in old_fields {
                let Some(new_field_ty) = new_fields.get(field_name) else {
                    return Err(EntryGlobalsError::IncompatibleLayout {
                        name: global_name.to_owned(),
                        detail: format!("partial record field `{field_name}` was removed"),
                    });
                };
                check_declared_type_compatible(
                    global_name,
                    old_field_ty,
                    new_field_ty,
                    coordinates,
                    destination,
                    depth + 1,
                )
                .map_err(|error| match error {
                    EntryGlobalsError::IncompatibleType { detail, .. } => {
                        EntryGlobalsError::IncompatibleLayout {
                            name: global_name.to_owned(),
                            detail: format!(
                                "partial record field `{field_name}` changed: {detail}"
                            ),
                        }
                    }
                    other => other,
                })?;
            }
            Ok(())
        }

        (T::List(old_inner), T::List(new_inner))
        | (T::Optional(old_inner), T::Optional(new_inner)) => check_declared_type_compatible(
            global_name,
            old_inner,
            new_inner,
            coordinates,
            destination,
            depth + 1,
        ),

        (T::Map(old_key, old_val), T::Map(new_key, new_val)) => {
            check_declared_type_compatible(
                global_name,
                old_key,
                new_key,
                coordinates,
                destination,
                depth + 1,
            )?;
            check_declared_type_compatible(
                global_name,
                old_val,
                new_val,
                coordinates,
                destination,
                depth + 1,
            )
        }

        (T::TupleOf(old_items), T::TupleOf(new_items)) => {
            if old_items.len() != new_items.len() {
                return Err(EntryGlobalsError::IncompatibleType {
                    name: global_name.to_owned(),
                    detail: "tuple arity changed".into(),
                });
            }
            for (old_item, new_item) in old_items.iter().zip(new_items) {
                check_declared_type_compatible(
                    global_name,
                    old_item,
                    new_item,
                    coordinates,
                    destination,
                    depth + 1,
                )?;
            }
            Ok(())
        }

        (T::Union(old_members), T::Union(new_members)) => {
            for old_member in old_members {
                let mut matched = false;
                let mut fatal = None;
                for new_member in new_members {
                    match check_declared_type_compatible(
                        global_name,
                        old_member,
                        new_member,
                        coordinates,
                        destination,
                        depth + 1,
                    ) {
                        Ok(()) => {
                            matched = true;
                            break;
                        }
                        Err(
                            error @ (EntryGlobalsError::NeedsWiderProgram { .. }
                            | EntryGlobalsError::IncompatiblePrivateNominal { .. }
                            | EntryGlobalsError::Vm(_)),
                        ) => {
                            if fatal.is_none() {
                                fatal = Some(error);
                            }
                        }
                        Err(_) => {}
                    }
                }
                if !matched {
                    if let Some(error) = fatal {
                        return Err(error);
                    }
                    return Err(EntryGlobalsError::IncompatibleType {
                        name: global_name.to_owned(),
                        detail: "union member is no longer accepted by destination type".into(),
                    });
                }
            }
            Ok(())
        }

        (
            T::Callable {
                contexts: old_ctxs,
                receiver: old_recv,
                parameters: old_params,
                result: old_res,
            },
            T::Callable {
                contexts: new_ctxs,
                receiver: new_recv,
                parameters: new_params,
                result: new_res,
            },
        ) => {
            if old_ctxs.len() != new_ctxs.len() {
                return Err(EntryGlobalsError::IncompatibleType {
                    name: global_name.to_owned(),
                    detail: "callable context parameter count changed".into(),
                });
            }
            for (old_c, new_c) in old_ctxs.iter().zip(new_ctxs) {
                check_declared_type_compatible(
                    global_name,
                    old_c,
                    new_c,
                    coordinates,
                    destination,
                    depth + 1,
                )?;
            }
            match (old_recv, new_recv) {
                (None, None) => {}
                (Some(old_r), Some(new_r)) => check_declared_type_compatible(
                    global_name,
                    old_r,
                    new_r,
                    coordinates,
                    destination,
                    depth + 1,
                )?,
                _ => {
                    return Err(EntryGlobalsError::IncompatibleType {
                        name: global_name.to_owned(),
                        detail: "callable receiver changed".into(),
                    });
                }
            }
            if old_params.len() != new_params.len() {
                return Err(EntryGlobalsError::IncompatibleType {
                    name: global_name.to_owned(),
                    detail: "callable parameter count changed".into(),
                });
            }
            for (old_p, new_p) in old_params.iter().zip(new_params) {
                check_declared_type_compatible(
                    global_name,
                    old_p,
                    new_p,
                    coordinates,
                    destination,
                    depth + 1,
                )?;
            }
            check_declared_type_compatible(
                global_name,
                old_res,
                new_res,
                coordinates,
                destination,
                depth + 1,
            )
        }

        (T::Struct { .. } | T::Enum { .. }, _) | (_, T::Struct { .. } | T::Enum { .. }) => {
            Err(EntryGlobalsError::IncompatibleLayout {
                name: global_name.to_owned(),
                detail: format!("type changed from {old_ty:?} to {new_ty:?}"),
            })
        }

        _ => Err(EntryGlobalsError::IncompatibleType {
            name: global_name.to_owned(),
            detail: format!("type changed from {old_ty:?} to {new_ty:?}"),
        }),
    }
}

fn check_nominal_symbol_compatible(
    global_name: &str,
    old_id: SymbolId,
    new_id: SymbolId,
    coordinates: &mut Coordinates<'_>,
    destination: &LinkedProgram,
    is_layout: bool,
) -> Result<(), EntryGlobalsError> {
    if coordinates.is_private_nominal(old_id).is_some() {
        let mapped = coordinates
            .symbol(old_id)
            .map_err(|error| error.into_entry_error(false))?;
        if mapped == new_id {
            return Ok(());
        }
        return Err(if is_layout {
            EntryGlobalsError::IncompatibleLayout {
                name: global_name.to_owned(),
                detail: "private nominal identity changed".into(),
            }
        } else {
            EntryGlobalsError::IncompatibleType {
                name: global_name.to_owned(),
                detail: "private nominal identity changed".into(),
            }
        });
    }

    let old_name = coordinates
        .resolve_source_symbol(old_id)
        .ok_or_else(|| {
            EntryGlobalsError::InvalidSnapshot(format!("unknown saved nominal symbol {}", old_id.0))
        })?
        .to_owned();
    let new_name = destination
        .modules
        .first()
        .and_then(|module| module.execution_bytecode().symbols.resolve(new_id))
        .ok_or_else(|| {
            EntryGlobalsError::InvalidSnapshot(format!(
                "unknown destination nominal symbol {}",
                new_id.0
            ))
        })?;
    if old_name != new_name {
        return Err(if is_layout {
            EntryGlobalsError::IncompatibleLayout {
                name: global_name.to_owned(),
                detail: format!("nominal type changed from `{old_name}` to `{new_name}`"),
            }
        } else {
            EntryGlobalsError::IncompatibleType {
                name: global_name.to_owned(),
                detail: format!("nominal type changed from `{old_name}` to `{new_name}`"),
            }
        });
    }
    // Also verify `new_id` is not a private nominal masquerading under the same name.
    let dest_is_private = destination.modules.iter().any(|module| {
        module
            .private_nominals
            .iter()
            .any(|(_, canonical)| *canonical == new_id)
    });
    if dest_is_private {
        return Err(if is_layout {
            EntryGlobalsError::IncompatibleLayout {
                name: global_name.to_owned(),
                detail: format!("public nominal `{old_name}` became private"),
            }
        } else {
            EntryGlobalsError::IncompatibleType {
                name: global_name.to_owned(),
                detail: format!("public nominal `{old_name}` became private"),
            }
        });
    }
    // Ensure the symbol resolves cleanly via the coordinate table too.
    match coordinates.symbol(old_id) {
        Ok(mapped) if mapped == new_id => Ok(()),
        Ok(_) => Err(if is_layout {
            EntryGlobalsError::IncompatibleLayout {
                name: global_name.to_owned(),
                detail: format!("nominal symbol `{old_name}` resolved to a different identity"),
            }
        } else {
            EntryGlobalsError::IncompatibleType {
                name: global_name.to_owned(),
                detail: format!("nominal symbol `{old_name}` resolved to a different identity"),
            }
        }),
        Err(CoordinateError::MissingSymbol { .. }) => Err(if is_layout {
            EntryGlobalsError::IncompatibleLayout {
                name: global_name.to_owned(),
                detail: format!("nominal type `{old_name}` is absent from destination"),
            }
        } else {
            EntryGlobalsError::IncompatibleType {
                name: global_name.to_owned(),
                detail: format!("nominal type `{old_name}` is absent from destination"),
            }
        }),
        Err(error) => Err(error.into_entry_error(false)),
    }
}

/// Validates a rebased runtime value against its destination [`ScriptType`],
/// supporting shared aliases and cyclic heap graphs coinductively within
/// `MAX_TYPE_WORK` / `MAX_VALUE_DEPTH` budgets.
fn value_matches_type(
    value: &Value,
    ty: &ScriptType,
    heap: &ObjectHeap,
    nominal_types: &BTreeMap<SymbolId, ScriptType>,
) -> Result<bool, VmError> {
    enum Work<'a> {
        Check(Value, &'a ScriptType, usize),
        All(Vec<(Value, &'a ScriptType)>, usize),
        AllResult(Vec<(Value, &'a ScriptType)>, usize),
        Union(Value, &'a [ScriptType], usize, usize),
        UnionResult(Value, &'a [ScriptType], usize, usize),
        Leave(ObjectId, usize),
    }

    crate::objects::graph::admit(value)?;
    let mut pending = vec![Work::Check(value.clone(), ty, 0)];
    let mut results = Vec::new();
    let mut visiting = BTreeSet::<(ObjectId, usize)>::new();
    let mut remaining = MAX_TYPE_WORK;

    while let Some(work) = pending.pop() {
        match work {
            Work::Leave(id, ty_ptr) => {
                visiting.remove(&(id, ty_ptr));
            }
            Work::All(mut children, depth) => {
                if let Some((value, ty)) = children.pop() {
                    pending.push(Work::AllResult(children, depth));
                    pending.push(Work::Check(value, ty, depth));
                } else {
                    results.push(true);
                }
            }
            Work::AllResult(children, depth) => {
                let matched = results.pop().unwrap_or(false);
                if matched {
                    pending.push(Work::All(children, depth));
                } else {
                    results.push(false);
                }
            }
            Work::Union(value, types, index, depth) => {
                if let Some(ty) = types.get(index) {
                    pending.push(Work::UnionResult(value.clone(), types, index, depth));
                    pending.push(Work::Check(value, ty, depth + 1));
                } else {
                    results.push(false);
                }
            }
            Work::UnionResult(value, types, index, depth) => {
                let matched = results.pop().unwrap_or(false);
                if matched {
                    results.push(true);
                } else {
                    pending.push(Work::Union(value, types, index + 1, depth));
                }
            }
            Work::Check(value, ty, depth) => {
                if depth > MAX_VALUE_DEPTH || remaining == 0 {
                    return Err(crate::objects::graph::budget_error());
                }
                remaining -= 1;
                if matches!(ty, ScriptType::Any | ScriptType::TypeParameter(_)) {
                    match value {
                        Value::Uninitialized => {
                            results.push(false);
                            continue;
                        }
                        Value::Object(id) => {
                            let ty_ptr = ty as *const ScriptType as usize;
                            if !visiting.insert((id, ty_ptr)) {
                                results.push(true);
                                continue;
                            }
                            pending.push(Work::Leave(id, ty_ptr));
                            pending.push(Work::Check(heap.get(id)?, ty, depth));
                            continue;
                        }
                        Value::Typed { type_id, .. } => {
                            let Some(nominal_ty) = nominal_types.get(&type_id) else {
                                results.push(false);
                                continue;
                            };
                            pending.push(Work::Check(value, nominal_ty, depth + 1));
                            continue;
                        }
                        Value::Optional(Some(inner)) => {
                            pending.push(Work::Check(*inner, ty, depth + 1));
                            continue;
                        }
                        Value::List(values) | Value::Tuple(values) => {
                            if values.len() > remaining {
                                return Err(crate::objects::graph::budget_error());
                            }
                            let mut children: Vec<_> =
                                values.into_iter().map(|item| (item, ty)).collect();
                            children.reverse();
                            pending.push(Work::All(children, depth + 1));
                            continue;
                        }
                        Value::Map(values) => {
                            if values.len() > remaining {
                                return Err(crate::objects::graph::budget_error());
                            }
                            let mut children: Vec<_> =
                                values.into_values().map(|item| (item, ty)).collect();
                            children.reverse();
                            pending.push(Work::All(children, depth + 1));
                            continue;
                        }
                        Value::TextTemplate(template) => {
                            if template.captures.len() > remaining {
                                return Err(crate::objects::graph::budget_error());
                            }
                            let mut children: Vec<_> = template
                                .captures
                                .values()
                                .cloned()
                                .map(|item| (item, ty))
                                .collect();
                            children.reverse();
                            pending.push(Work::All(children, depth + 1));
                            continue;
                        }
                        _ => {
                            results.push(true);
                            continue;
                        }
                    }
                }
                if let Value::Object(id) = value {
                    let ty_ptr = ty as *const ScriptType as usize;
                    if !visiting.insert((id, ty_ptr)) {
                        // Coinductive cycle check: already verifying this exact
                        // object against this exact type node.
                        results.push(true);
                        continue;
                    }
                    pending.push(Work::Leave(id, ty_ptr));
                    pending.push(Work::Check(heap.get(id)?, ty, depth));
                    continue;
                }
                let children: Vec<(Value, &ScriptType)> = match (ty, value) {
                    (ScriptType::Unit, Value::Unit)
                    | (ScriptType::Ellipsis, Value::Ellipsis)
                    | (ScriptType::Bool, Value::Bool(_))
                    | (ScriptType::Float, Value::Number(_))
                    | (ScriptType::Duration, Value::Duration(_))
                    | (ScriptType::String, Value::String(_))
                    | (ScriptType::TextTemplate, Value::TextTemplate(_) | Value::String(_))
                    | (ScriptType::Symbol, Value::Symbol(_))
                    | (ScriptType::Selector, Value::Selector(_))
                    | (ScriptType::Module, Value::Module(_))
                    | (ScriptType::Task, Value::Task(_))
                    | (ScriptType::Tuple, Value::Tuple(_))
                    | (ScriptType::Int, Value::Int(_))
                    | (ScriptType::UInt, Value::UInt(_))
                    | (ScriptType::Optional(_), Value::Optional(None) | Value::Null)
                    | (
                        ScriptType::Function | ScriptType::Callable { .. },
                        Value::Function { .. } | Value::Closure { .. },
                    )
                    | (ScriptType::Named(_), Value::Handle { .. }) => {
                        results.push(true);
                        continue;
                    }
                    (ScriptType::Named(expected), Value::Typed { type_id, .. }) => {
                        results.push(type_id == *expected);
                        continue;
                    }
                    (ScriptType::Optional(inner), Value::Optional(Some(value))) => {
                        vec![(*value, inner)]
                    }
                    (ScriptType::Optional(inner), value) => vec![(value, inner)],
                    (ScriptType::TupleOf(types), Value::Tuple(values))
                        if types.len() == values.len() =>
                    {
                        values.into_iter().zip(types).collect()
                    }
                    (ScriptType::List(element), Value::List(values)) => values
                        .into_iter()
                        .map(|value| (value, element.as_ref()))
                        .collect(),
                    (ScriptType::Record(fields), Value::Map(values))
                        if fields.len() == values.len()
                            && values.keys().all(|name| fields.contains_key(name)) =>
                    {
                        values
                            .into_iter()
                            .filter_map(|(name, value)| fields.get(&name).map(|ty| (value, ty)))
                            .collect()
                    }
                    (ScriptType::Record(fields), Value::Typed { value, .. }) => {
                        let Some(values) = deref_map(*value, heap, &mut remaining)? else {
                            results.push(false);
                            continue;
                        };
                        if fields.len() != values.len()
                            || !values.keys().all(|name| fields.contains_key(name))
                        {
                            results.push(false);
                            continue;
                        }
                        values
                            .into_iter()
                            .filter_map(|(name, value)| fields.get(&name).map(|ty| (value, ty)))
                            .collect()
                    }
                    (ScriptType::PartialRecord(fields), Value::Map(values))
                        if values.keys().all(|name| fields.contains_key(name)) =>
                    {
                        values
                            .into_iter()
                            .filter_map(|(name, value)| fields.get(&name).map(|ty| (value, ty)))
                            .collect()
                    }
                    (ScriptType::PartialRecord(fields), Value::Typed { value, .. }) => {
                        let Some(values) = deref_map(*value, heap, &mut remaining)? else {
                            results.push(false);
                            continue;
                        };
                        if !values.keys().all(|name| fields.contains_key(name)) {
                            results.push(false);
                            continue;
                        }
                        values
                            .into_iter()
                            .filter_map(|(name, value)| fields.get(&name).map(|ty| (value, ty)))
                            .collect()
                    }
                    (ScriptType::Map(key, element), Value::Map(values))
                        if **key == ScriptType::String =>
                    {
                        values
                            .into_values()
                            .map(|value| (value, element.as_ref()))
                            .collect()
                    }
                    (ScriptType::Union(types), value) => {
                        pending.push(Work::Union(value, types, 0, depth));
                        continue;
                    }
                    (
                        ScriptType::Enum { name, variants, .. },
                        Value::Typed { type_id, value },
                    ) if *name == type_id => {
                        let Value::Tuple(mut fields) = *value else {
                            results.push(false);
                            continue;
                        };
                        let Some(Value::Symbol(tag)) = fields.first() else {
                            results.push(false);
                            continue;
                        };
                        let Some(types) = variants.get(tag) else {
                            results.push(false);
                            continue;
                        };
                        if types.len().checked_add(1) != Some(fields.len()) {
                            results.push(false);
                            continue;
                        }
                        fields.remove(0);
                        fields.into_iter().zip(types).collect()
                    }
                    (
                        ScriptType::Struct { name, fields, .. },
                        Value::Typed { type_id, value },
                    ) if *name == type_id => {
                        let Some(values) = deref_map(*value, heap, &mut remaining)? else {
                            results.push(false);
                            continue;
                        };
                        if fields.len() != values.len()
                            || !values.keys().all(|name| fields.contains_key(name))
                        {
                            results.push(false);
                            continue;
                        }
                        values
                            .into_iter()
                            .filter_map(|(name, value)| fields.get(&name).map(|ty| (value, ty)))
                            .collect()
                    }
                    _ => {
                        results.push(false);
                        continue;
                    }
                };
                if children.len() > remaining {
                    return Err(crate::objects::graph::budget_error());
                }
                let mut children = children;
                children.reverse();
                pending.push(Work::All(children, depth + 1));
            }
        }
    }
    Ok(results.pop().unwrap_or(false))
}

fn deref_map(
    mut value: Value,
    heap: &ObjectHeap,
    remaining: &mut usize,
) -> Result<Option<crate::IndexMap<String, Value>>, VmError> {
    let mut seen = BTreeSet::new();
    while let Value::Object(id) = value {
        *remaining = remaining
            .checked_sub(1)
            .ok_or_else(crate::objects::graph::budget_error)?;
        if !seen.insert(id) {
            return Ok(None);
        }
        value = heap.get(id)?;
    }
    match value {
        Value::Map(values) => Ok(Some(values)),
        _ => Ok(None),
    }
}

/// Canonical hash of all executable code in `module` (entry instructions,
/// functions, and closure regions), normalizing symbol IDs, string IDs, and
/// linked global slot indices to their canonical names.
pub(super) fn module_code_hash(module: &LinkedModule) -> [u8; 32] {
    let code = &module.bytecode;
    let mut h = blake3::Hasher::new();
    h.update(b"hiraku/module-code/v1\0");
    hash_u64(&mut h, code.version as u64);
    hash_u64(&mut h, code.local_count as u64);
    hash_u64(&mut h, code.register_count as u64);
    hash_u64(&mut h, code.shared_locals.len() as u64);
    for &shared in &code.shared_locals {
        h.update(&[u8::from(shared)]);
    }
    hash_instructions(&mut h, &code.instructions, code);
    hash_u64(&mut h, code.functions.len() as u64);
    for function in &code.functions {
        hash_sym(&mut h, function.name, code);
        h.update(&[u8::from(function.exported)]);
        hash_u64(&mut h, function.register_count as u64);
        hash_u64(&mut h, function.parameters.len() as u64);
        for &param in &function.parameters {
            hash_u64(&mut h, param as u64);
        }
        hash_signature(&mut h, &function.signature, code);
        hash_instructions(&mut h, &function.instructions, code);
    }
    hash_u64(&mut h, code.regions.len() as u64);
    for region in &code.regions {
        hash_u64(&mut h, region.captures.len() as u64);
        for &capture in &region.captures {
            hash_u64(&mut h, capture as u64);
        }
        hash_u64(&mut h, region.parameters.len() as u64);
        for &param in &region.parameters {
            hash_u64(&mut h, param as u64);
        }
        hash_u64(&mut h, region.register_count as u64);
        hash_signature(&mut h, &region.signature, code);
        hash_instructions(&mut h, &region.instructions, code);
    }
    *h.finalize().as_bytes()
}

/// Canonical hash of only the top-level module initializer instructions.
fn module_init_code_hash(module: &LinkedModule) -> [u8; 32] {
    let code = &module.bytecode;
    let mut h = blake3::Hasher::new();
    h.update(b"hiraku/module-init/v1\0");
    hash_instructions(&mut h, &code.instructions, code);
    *h.finalize().as_bytes()
}

fn hash_tag(h: &mut blake3::Hasher, tag: u8) {
    h.update(&[tag]);
}

fn hash_u64(h: &mut blake3::Hasher, value: u64) {
    h.update(&value.to_le_bytes());
}

fn hash_str(h: &mut blake3::Hasher, value: &str) {
    hash_u64(h, value.len() as u64);
    h.update(value.as_bytes());
}

fn hash_sym(h: &mut blake3::Hasher, id: SymbolId, code: &crate::Bytecode) {
    match code.symbols.resolve(id) {
        Some(name) => {
            hash_tag(h, 1);
            hash_str(h, name);
        }
        None => {
            hash_tag(h, 0);
            hash_u64(h, id.0 as u64);
        }
    }
}

fn hash_string_id(h: &mut blake3::Hasher, id: crate::StringId, code: &crate::Bytecode) {
    match code.strings.get(id) {
        Some(text) => {
            hash_tag(h, 1);
            hash_str(h, text);
        }
        None => {
            hash_tag(h, 0);
            hash_u64(h, id.0 as u64);
        }
    }
}

fn hash_global_slot(h: &mut blake3::Hasher, slot: u32, code: &crate::Bytecode) {
    match code.global_name(slot) {
        Some(name) => {
            hash_tag(h, 1);
            hash_str(h, name);
        }
        None => {
            hash_tag(h, 0);
            hash_u64(h, slot as u64);
        }
    }
}

fn hash_type(h: &mut blake3::Hasher, ty: &ScriptType, code: &crate::Bytecode) {
    use ScriptType as T;
    match ty {
        T::Never => hash_tag(h, 0),
        T::Any => hash_tag(h, 1),
        T::Unit => hash_tag(h, 2),
        T::Ellipsis => hash_tag(h, 3),
        T::Bool => hash_tag(h, 4),
        T::Int => hash_tag(h, 5),
        T::UInt => hash_tag(h, 6),
        T::Float => hash_tag(h, 7),
        T::Duration => hash_tag(h, 9),
        T::String => hash_tag(h, 10),
        T::TextTemplate => hash_tag(h, 11),
        T::Symbol => hash_tag(h, 12),
        T::Selector => hash_tag(h, 13),
        T::Module => hash_tag(h, 14),
        T::Function => hash_tag(h, 15),
        T::Task => hash_tag(h, 16),
        T::Tuple => hash_tag(h, 17),
        T::TypeParameter(id) => {
            hash_tag(h, 18);
            hash_sym(h, *id, code);
        }
        T::Named(id) => {
            hash_tag(h, 19);
            hash_sym(h, *id, code);
        }
        T::Callable {
            contexts,
            receiver,
            parameters,
            result,
        } => {
            hash_tag(h, 20);
            if !contexts.is_empty() {
                hash_tag(h, 2);
                hash_u64(h, contexts.len() as u64);
                for c in contexts {
                    hash_type(h, c, code);
                }
            }
            match receiver {
                Some(r) => {
                    hash_tag(h, 1);
                    hash_type(h, r, code);
                }
                None => hash_tag(h, 0),
            }
            hash_u64(h, parameters.len() as u64);
            for p in parameters {
                hash_type(h, p, code);
            }
            hash_type(h, result, code);
        }
        T::TupleOf(items) => {
            hash_tag(h, 21);
            hash_u64(h, items.len() as u64);
            for item in items {
                hash_type(h, item, code);
            }
        }
        T::Enum {
            name,
            arguments,
            variants,
        } => {
            hash_tag(h, 22);
            hash_sym(h, *name, code);
            hash_u64(h, arguments.len() as u64);
            for arg in arguments {
                hash_type(h, arg, code);
            }
            hash_u64(h, variants.len() as u64);
            for (vname, fields) in variants {
                hash_str(h, vname);
                hash_u64(h, fields.len() as u64);
                for field in fields {
                    hash_type(h, field, code);
                }
            }
        }
        T::Struct {
            name,
            arguments,
            fields,
            field_order,
        } => {
            hash_tag(h, 23);
            hash_sym(h, *name, code);
            hash_u64(h, arguments.len() as u64);
            for arg in arguments {
                hash_type(h, arg, code);
            }
            hash_u64(h, fields.len() as u64);
            for (fname, fty) in fields {
                hash_str(h, fname);
                hash_type(h, fty, code);
            }
            hash_u64(h, field_order.len() as u64);
            for fname in field_order {
                hash_str(h, fname);
            }
        }
        T::Union(items) => {
            hash_tag(h, 24);
            hash_u64(h, items.len() as u64);
            for item in items {
                hash_type(h, item, code);
            }
        }
        T::Optional(inner) => {
            hash_tag(h, 25);
            hash_type(h, inner, code);
        }
        T::List(inner) => {
            hash_tag(h, 26);
            hash_type(h, inner, code);
        }
        T::Record(fields) => {
            hash_tag(h, 27);
            hash_u64(h, fields.len() as u64);
            for (fname, fty) in fields {
                hash_str(h, fname);
                hash_type(h, fty, code);
            }
        }
        T::PartialRecord(fields) => {
            hash_tag(h, 28);
            hash_u64(h, fields.len() as u64);
            for (fname, fty) in fields {
                hash_str(h, fname);
                hash_type(h, fty, code);
            }
        }
        T::Map(k, v) => {
            hash_tag(h, 29);
            hash_type(h, k, code);
            hash_type(h, v, code);
        }
    }
}

fn hash_signature(
    h: &mut blake3::Hasher,
    sig: &crate::FunctionSignature,
    code: &crate::Bytecode,
) {
    match &sig.receiver {
        Some(r) => {
            hash_tag(h, 1);
            hash_type(h, r, code);
        }
        None => hash_tag(h, 0),
    }
    hash_u64(h, sig.parameters.len() as u64);
    for p in &sig.parameters {
        hash_type(h, p, code);
    }
    match &sig.variadic {
        Some(v) => {
            hash_tag(h, 1);
            hash_type(h, v, code);
        }
        None => hash_tag(h, 0),
    }
    hash_type(h, &sig.result, code);
    hash_u64(h, sig.auto_bounds.len() as u64);
    for (param, proto) in &sig.auto_bounds {
        hash_sym(h, *param, code);
        hash_str(h, proto);
    }
}

fn hash_slice(h: &mut blake3::Hasher, slice: crate::vm::RegisterSlice) {
    hash_u64(h, slice.start.0 as u64);
    hash_u64(h, slice.count as u64);
}

fn hash_instructions(h: &mut blake3::Hasher, instructions: &[Instruction], code: &crate::Bytecode) {
    use crate::Constant as C;
    use Instruction as I;
    hash_u64(h, instructions.len() as u64);
    for instr in instructions {
        match instr {
            I::InitializeParameters => hash_tag(h, 0),
            I::Panic { message } => {
                hash_tag(h, 1);
                hash_u64(h, message.0 as u64);
            }
            I::Udf(id) => {
                hash_tag(h, 2);
                hash_string_id(h, *id, code);
            }
            I::Constant { dst, value } => {
                hash_tag(h, 3);
                hash_u64(h, dst.0 as u64);
                match value {
                    C::Int(v) => {
                        hash_tag(h, 0);
                        h.update(&v.to_le_bytes());
                    }
                    C::UInt(v) => {
                        hash_tag(h, 1);
                        h.update(&v.to_le_bytes());
                    }
                    C::Duration(v) => {
                        hash_tag(h, 2);
                        h.update(&v.as_nanos().to_le_bytes());
                    }
                    C::Uninitialized => hash_tag(h, 3),
                    C::Null => hash_tag(h, 4),
                    C::Ellipsis => hash_tag(h, 5),
                    C::Bool(v) => {
                        h.update(&[6, u8::from(*v)]);
                    }
                    C::Number(v) => {
                        hash_tag(h, 7);
                        h.update(&v.to_bits().to_le_bytes());
                    }
                    C::String(id) => {
                        hash_tag(h, 9);
                        hash_string_id(h, *id, code);
                    }
                    C::Module(id) => {
                        hash_tag(h, 10);
                        hash_string_id(h, *id, code);
                    }
                    C::Symbol(id) => {
                        hash_tag(h, 11);
                        hash_sym(h, *id, code);
                    }
                    C::Selector(id) => {
                        hash_tag(h, 12);
                        hash_sym(h, *id, code);
                    }
                    C::Function(id) => {
                        hash_tag(h, 13);
                        hash_sym(h, *id, code);
                    }
                    C::Unit => hash_tag(h, 14),
                }
            }
            I::Move { dst, src } => {
                hash_tag(h, 4);
                hash_u64(h, dst.0 as u64);
                hash_u64(h, src.0 as u64);
            }
            I::MakeClosure { dst, region } => {
                hash_tag(h, 5);
                hash_u64(h, dst.0 as u64);
                hash_u64(h, *region as u64);
            }
            I::LoadLocal { dst, local } => {
                hash_tag(h, 6);
                hash_u64(h, dst.0 as u64);
                hash_u64(h, *local as u64);
            }
            I::StoreLocal {
                local,
                src,
                initialize,
            } => {
                hash_tag(h, 7);
                hash_u64(h, *local as u64);
                hash_u64(h, src.0 as u64);
                hash_tag(h, u8::from(*initialize));
            }
            I::LoadGlobal { dst, global } => {
                hash_tag(h, 8);
                hash_u64(h, dst.0 as u64);
                hash_global_slot(h, *global, code);
            }
            I::GlobalInitialized { dst, global } => {
                hash_tag(h, 9);
                hash_u64(h, dst.0 as u64);
                hash_global_slot(h, *global, code);
            }
            I::StoreGlobal { global, src } => {
                hash_tag(h, 10);
                hash_global_slot(h, *global, code);
                hash_u64(h, src.0 as u64);
            }
            I::GetMember {
                dst,
                object,
                member,
                safe,
                optional_field,
            } => {
                hash_tag(h, 11);
                hash_u64(h, dst.0 as u64);
                hash_u64(h, object.0 as u64);
                hash_sym(h, *member, code);
                h.update(&[u8::from(*safe), u8::from(*optional_field)]);
            }
            I::SetMember {
                dst,
                object,
                member,
                value,
            } => {
                hash_tag(h, 12);
                hash_u64(h, dst.0 as u64);
                hash_u64(h, object.0 as u64);
                hash_sym(h, *member, code);
                hash_u64(h, value.0 as u64);
            }
            I::UnaryMinus { dst, value } => {
                hash_tag(h, 13);
                hash_u64(h, dst.0 as u64);
                hash_u64(h, value.0 as u64);
            }
            I::ToString { dst, value } => {
                hash_tag(h, 14);
                hash_u64(h, dst.0 as u64);
                hash_u64(h, value.0 as u64);
            }
            I::JoinStrings { dst, values } => {
                hash_tag(h, 15);
                hash_u64(h, dst.0 as u64);
                hash_slice(h, *values);
            }
            I::MakeTextTemplate(tpl) => {
                hash_tag(h, 16);
                hash_u64(h, tpl.dst.0 as u64);
                hash_string_id(h, tpl.source, code);
                match tpl.id {
                    Some(id) => {
                        hash_tag(h, 1);
                        hash_string_id(h, id, code);
                    }
                    None => hash_tag(h, 0),
                }
                hash_u64(h, tpl.paths.len() as u64);
                for &path in &tpl.paths {
                    hash_string_id(h, path, code);
                }
                hash_slice(h, tpl.values);
            }
            I::Cast(cast) => {
                hash_tag(h, 17);
                hash_u64(h, cast.dst.0 as u64);
                hash_u64(h, cast.value.0 as u64);
                hash_type(h, &cast.target, code);
                hash_str(h, &format!("{:?}", cast.mode));
            }
            I::AutoOp(op) => {
                hash_tag(h, 18);
                hash_u64(h, op.dst.0 as u64);
                hash_str(h, &format!("{:?}", op.op));
                match op.value {
                    Some(v) => {
                        hash_tag(h, 1);
                        hash_u64(h, v.0 as u64);
                    }
                    None => hash_tag(h, 0),
                }
                hash_type(h, &op.target, code);
            }
            I::MakeOptional { dst, value } => {
                hash_tag(h, 19);
                hash_u64(h, dst.0 as u64);
                hash_u64(h, value.0 as u64);
            }
            I::Binary {
                dst,
                op,
                left,
                right,
            } => {
                hash_tag(h, 20);
                hash_u64(h, dst.0 as u64);
                hash_str(h, &format!("{op:?}"));
                hash_u64(h, left.0 as u64);
                hash_u64(h, right.0 as u64);
            }
            I::MakeTuple { dst, values } => {
                hash_tag(h, 21);
                hash_u64(h, dst.0 as u64);
                hash_slice(h, *values);
            }
            I::MakeList { dst, values } => {
                hash_tag(h, 22);
                hash_u64(h, dst.0 as u64);
                hash_slice(h, *values);
            }
            I::IsVariant {
                dst,
                value,
                type_name,
                variant,
            } => {
                hash_tag(h, 23);
                hash_u64(h, dst.0 as u64);
                hash_u64(h, value.0 as u64);
                hash_sym(h, *type_name, code);
                hash_sym(h, *variant, code);
            }
            I::VariantField { dst, value, index } => {
                hash_tag(h, 24);
                hash_u64(h, dst.0 as u64);
                hash_u64(h, value.0 as u64);
                hash_u64(h, *index as u64);
            }
            I::MakeVariant {
                dst,
                type_name,
                variant,
                values,
            } => {
                hash_tag(h, 25);
                hash_u64(h, dst.0 as u64);
                hash_sym(h, *type_name, code);
                hash_sym(h, *variant, code);
                hash_slice(h, *values);
            }
            I::MakeMap(map) => {
                hash_tag(h, 26);
                hash_u64(h, map.dst.0 as u64);
                match map.type_name {
                    Some(id) => {
                        hash_tag(h, 1);
                        hash_sym(h, id, code);
                    }
                    None => hash_tag(h, 0),
                }
                hash_u64(h, map.names.len() as u64);
                for &name in &map.names {
                    hash_sym(h, name, code);
                }
                hash_slice(h, map.values);
            }
            I::Call(call) => {
                hash_tag(h, 27);
                hash_u64(h, call.dst.0 as u64);
                hash_sym(h, call.function, code);
                match call.receiver {
                    Some(r) => {
                        hash_tag(h, 1);
                        hash_u64(h, r.0 as u64);
                    }
                    None => hash_tag(h, 0),
                }
                hash_u64(h, call.labels.len() as u64);
                for label in &call.labels {
                    match label {
                        Some(id) => {
                            hash_tag(h, 1);
                            hash_sym(h, *id, code);
                        }
                        None => hash_tag(h, 0),
                    }
                }
                hash_slice(h, call.arguments);
                hash_u64(h, call.argument_types.len() as u64);
                for arg in &call.argument_types {
                    hash_tag(h, u8::from(arg.numeric_literal));
                    hash_type(h, &arg.ty, code);
                }
                // Sort type bindings by canonical symbol name so symbol numbering
                // differences do not alter the hash.
                let mut bindings: Vec<_> = call
                    .type_bindings
                    .iter()
                    .map(|(sym, ty)| (code.symbols.resolve(*sym).unwrap_or(""), *sym, ty))
                    .collect();
                bindings.sort_by(|a, b| a.0.cmp(b.0).then_with(|| a.1.cmp(&b.1)));
                hash_u64(h, bindings.len() as u64);
                for (_, sym, ty) in bindings {
                    hash_sym(h, sym, code);
                    hash_type(h, ty, code);
                }
            }
            I::CallValue(call) => {
                hash_tag(h, 28);
                hash_u64(h, call.dst.0 as u64);
                hash_u64(h, call.callee.0 as u64);
                hash_u64(h, call.labels.len() as u64);
                for label in &call.labels {
                    match label {
                        Some(id) => {
                            hash_tag(h, 1);
                            hash_sym(h, *id, code);
                        }
                        None => hash_tag(h, 0),
                    }
                }
                hash_slice(h, call.arguments);
            }
            I::AssertNonNull { dst, value } => {
                hash_tag(h, 29);
                hash_u64(h, dst.0 as u64);
                hash_u64(h, value.0 as u64);
            }
            I::Statement {
                value,
                string,
                emit_value,
            } => {
                hash_tag(h, 30);
                hash_u64(h, value.0 as u64);
                h.update(&[u8::from(*string), u8::from(*emit_value)]);
            }
            I::Jump(target) => {
                hash_tag(h, 31);
                hash_u64(h, *target as u64);
            }
            I::Branch {
                condition,
                then_target,
                else_target,
            } => {
                hash_tag(h, 32);
                hash_u64(h, condition.0 as u64);
                hash_u64(h, *then_target as u64);
                hash_u64(h, *else_target as u64);
            }
            I::Return(value) => {
                hash_tag(h, 33);
                match value {
                    Some(v) => {
                        hash_tag(h, 1);
                        hash_u64(h, v.0 as u64);
                    }
                    None => hash_tag(h, 0),
                }
            }
            I::Halt => hash_tag(h, 34),
            I::FormatValue(format) => {
                hash_tag(h, 35);
                hash_u64(h, format.dst.0 as u64);
                hash_u64(h, format.value.0 as u64);
                let spec = &format.spec;
                h.update(&(spec.fill as u32).to_le_bytes());
                h.update(&[
                    spec.align.map_or(0, |align| align as u8 + 1),
                    u8::from(spec.plus),
                    u8::from(spec.zero),
                    spec.kind.map_or(0, |kind| kind as u8 + 1),
                ]);
                h.update(&spec.width.map_or(u32::MAX, u32::from).to_le_bytes());
                h.update(&spec.precision.map_or(u32::MAX, u32::from).to_le_bytes());
            }
            I::TupleIndex {
                dst,
                object,
                index,
                safe,
            } => {
                hash_tag(h, 36);
                hash_u64(h, dst.0 as u64);
                hash_u64(h, object.0 as u64);
                hash_u64(h, *index as u64);
                h.update(&[u8::from(*safe)]);
            }
            I::StructuralEqual { dst, left, right } => {
                hash_tag(h, 37);
                hash_u64(h, dst.0 as u64);
                hash_u64(h, left.0 as u64);
                hash_u64(h, right.0 as u64);
            }
            I::FormatDebug { dst, value } => {
                hash_tag(h, 38);
                hash_u64(h, dst.0 as u64);
                hash_u64(h, value.0 as u64);
            }
            I::StringContains { dst, left, right } => {
                hash_tag(h, 39);
                hash_u64(h, dst.0 as u64);
                hash_u64(h, left.0 as u64);
                hash_u64(h, right.0 as u64);
            }
            I::StringStartsWith { dst, left, right } => {
                hash_tag(h, 40);
                hash_u64(h, dst.0 as u64);
                hash_u64(h, left.0 as u64);
                hash_u64(h, right.0 as u64);
            }
            I::StringEndsWith { dst, left, right } => {
                hash_tag(h, 41);
                hash_u64(h, dst.0 as u64);
                hash_u64(h, left.0 as u64);
                hash_u64(h, right.0 as u64);
            }
        }
    }
}

fn collect_type_symbol_ids(ty: &ScriptType, out: &mut BTreeSet<SymbolId>) {
    crate::contract::map_type_symbols(ty, &mut |id| {
        out.insert(id);
        id
    });
}

fn module_matches_owner(module: &EntryModuleCoordinate, owner: &EntryGlobalOwner) -> bool {
    match owner {
        EntryGlobalOwner::NamedModule(name) => module.name.as_deref() == Some(name.as_str()),
        EntryGlobalOwner::ScriptPath(path) => {
            module.name.is_none() && module.source_path.as_deref() == Some(path.as_str())
        }
        EntryGlobalOwner::UnnamedEntry => module.name.is_none() && module.source_path.is_none(),
        EntryGlobalOwner::Embedding => false,
    }
}

fn module_absent_from_destination(
    module: &EntryModuleCoordinate,
    dest: &DestinationContext<'_>,
) -> bool {
    if let Some(name) = module.name.as_deref() {
        !dest.named_modules.contains(name)
    } else if let Some(path) = module.source_path.as_deref() {
        !dest.script_paths.contains(path)
    } else {
        !dest.has_unnamed_pathless
    }
}

fn module_present_in_coords(module: &EntryModuleCoordinate, coords: &EntryCoordinates) -> bool {
    if let Some(name) = module.name.as_deref() {
        coords
            .modules
            .iter()
            .any(|existing| existing.name.as_deref() == Some(name))
    } else if let Some(path) = module.source_path.as_deref() {
        coords
            .modules
            .iter()
            .any(|existing| existing.name.is_none() && existing.source_path.as_deref() == Some(path))
    } else {
        coords
            .modules
            .iter()
            .any(|existing| existing.name.is_none() && existing.source_path.is_none())
    }
}

pub(super) fn carry_dormant_metadata_for_transfer(
    previous: &GlobalFrame,
    source: &LinkedProgram,
    destination: &LinkedProgram,
    extra_names: &[String],
) -> Option<DormantEntryMetadata> {
    let dest_named: BTreeSet<&str> = destination
        .modules
        .iter()
        .filter_map(|module| module.name.as_deref())
        .collect();
    let dormant_modules: BTreeSet<String> = previous
        .initialized_modules()
        .iter()
        .filter(|name| !dest_named.contains(name.as_str()))
        .cloned()
        .collect();
    if extra_names.is_empty() && dormant_modules.is_empty() {
        return None;
    }

    let source_schema = build_entry_schema(source);
    let source_coords = build_entry_coordinates(source);
    let dormant_global_names: BTreeSet<String> = extra_names.iter().cloned().collect();
    extract_dormant_metadata(
        &source_coords.symbols,
        &source_schema,
        &source_coords.modules,
        &dormant_global_names,
        &dormant_modules,
        destination,
    )
}

fn extract_dormant_metadata(
    source_symbols: &SymbolManifest,
    source_schema: &EntrySchema,
    source_modules: &[EntryModuleCoordinate],
    dormant_global_names: &BTreeSet<String>,
    dormant_modules: &BTreeSet<String>,
    destination: &LinkedProgram,
) -> Option<DormantEntryMetadata> {
    if dormant_global_names.is_empty() && dormant_modules.is_empty() {
        return None;
    }

    let dest_context = DestinationContext::new(destination);
    let mut kept_globals = BTreeMap::new();
    let mut needed_owners = BTreeSet::new();
    let mut needed_syms = BTreeSet::new();

    for (name, decl) in &source_schema.globals {
        let owned_by_dormant_module = destination.globals.slot(name).is_none()
            && decl.owners.iter().any(|owner| {
                matches!(owner, EntryGlobalOwner::NamedModule(mod_name) if dormant_modules.contains(mod_name))
            });
        if dormant_global_names.contains(name) || owned_by_dormant_module {
            kept_globals.insert(name.clone(), decl.clone());
            for owner in &decl.owners {
                needed_owners.insert(owner.clone());
            }
            collect_type_symbol_ids(&decl.ty, &mut needed_syms);
        }
    }

    let mut keep_mod_indices = BTreeSet::new();
    for (idx, module) in source_modules.iter().enumerate() {
        if !module_absent_from_destination(module, &dest_context) {
            continue;
        }
        let is_dormant_mod = module
            .name
            .as_deref()
            .is_some_and(|name| dormant_modules.contains(name));
        let owns_kept_global = needed_owners
            .iter()
            .any(|owner| module_matches_owner(module, owner));
        let owns_needed_private = module
            .private_nominals
            .iter()
            .any(|(sym, _)| needed_syms.contains(sym));
        if is_dormant_mod || owns_kept_global || owns_needed_private {
            keep_mod_indices.insert(idx);
        }
    }

    if kept_globals.is_empty() && keep_mod_indices.is_empty() {
        return None;
    }

    // Transitively retain nominal type schemas, private-nominal owners, and
    // absent function-target modules referenced by kept dormant items.
    let mut kept_nominals = BTreeMap::new();
    loop {
        let prev_mods = keep_mod_indices.len();
        let prev_nominals = kept_nominals.len();
        let prev_syms = needed_syms.len();

        let current_mods: Vec<usize> = keep_mod_indices.iter().copied().collect();
        for idx in current_mods {
            let module = &source_modules[idx];
            for (sym, _) in &module.private_nominals {
                needed_syms.insert(*sym);
            }
            for &(caller_sym, target_mod, target_sym) in &module.function_targets {
                needed_syms.insert(caller_sym);
                needed_syms.insert(target_sym);
                if let Some(target) = source_modules.get(target_mod as usize)
                    && module_absent_from_destination(target, &dest_context)
                {
                    keep_mod_indices.insert(target_mod as usize);
                }
            }
        }

        let current_syms: Vec<SymbolId> = needed_syms.iter().copied().collect();
        for sym in current_syms {
            if !kept_nominals.contains_key(&sym)
                && let Some(ty) = source_schema.nominal_types.get(&sym)
            {
                collect_type_symbol_ids(ty, &mut needed_syms);
                kept_nominals.insert(sym, ty.clone());
            }
        }

        for (idx, module) in source_modules.iter().enumerate() {
            if !keep_mod_indices.contains(&idx)
                && module_absent_from_destination(module, &dest_context)
                && module
                    .private_nominals
                    .iter()
                    .any(|(sym, _)| needed_syms.contains(sym))
            {
                keep_mod_indices.insert(idx);
            }
        }

        if keep_mod_indices.len() == prev_mods
            && kept_nominals.len() == prev_nominals
            && needed_syms.len() == prev_syms
        {
            break;
        }
    }

    let mut interner = crate::SymbolInterner::default();
    let mut sym_map = BTreeMap::<SymbolId, SymbolId>::new();
    let mut remap_sym = |old_id: SymbolId| -> SymbolId {
        if let Some(&mapped) = sym_map.get(&old_id) {
            return mapped;
        }
        let Some(name) = source_symbols.resolve(old_id) else {
            return old_id;
        };
        let mapped = interner.intern(name);
        sym_map.insert(old_id, mapped);
        mapped
    };

    let old_mod_to_new: BTreeMap<u32, u32> = keep_mod_indices
        .iter()
        .enumerate()
        .map(|(new_idx, &old_idx)| (old_idx as u32, new_idx as u32))
        .collect();

    let globals = kept_globals
        .into_iter()
        .map(|(name, mut decl)| {
            decl.ty = crate::contract::map_type_symbols(&decl.ty, &mut remap_sym);
            (name, decl)
        })
        .collect();

    let nominal_types = kept_nominals
        .into_iter()
        .map(|(old_sym, ty)| {
            let new_sym = remap_sym(old_sym);
            let mapped_ty = crate::contract::map_type_symbols(&ty, &mut remap_sym);
            (new_sym, mapped_ty)
        })
        .collect();

    let modules = keep_mod_indices
        .into_iter()
        .map(|old_idx| {
            let mut module = source_modules[old_idx].clone();
            module.private_nominals = module
                .private_nominals
                .into_iter()
                .map(|(sym, decl_name)| (remap_sym(sym), decl_name))
                .collect();
            module.function_targets = module
                .function_targets
                .into_iter()
                .filter_map(|(caller_sym, target_mod, target_sym)| {
                    let &new_target_mod = old_mod_to_new.get(&target_mod)?;
                    Some((remap_sym(caller_sym), new_target_mod, remap_sym(target_sym)))
                })
                .collect();
            module
        })
        .collect();

    let initialized_modules = dormant_modules
        .iter()
        .filter(|name| !dest_context.named_modules.contains(name.as_str()))
        .cloned()
        .collect();

    Some(DormantEntryMetadata {
        symbols: interner.manifest(),
        globals,
        nominal_types,
        modules,
        initialized_modules,
    })
}

fn merge_dormant_metadata(
    dormant: &DormantEntryMetadata,
    extra_slots: &BTreeMap<String, u32>,
    dormant_modules: &BTreeSet<String>,
    schema: &mut EntrySchema,
    coordinates: &mut EntryCoordinates,
) -> Result<(), EntryGlobalsError> {
    let mut globals_to_merge = Vec::new();
    let mut merged_owners = BTreeSet::new();
    let mut referenced_syms = BTreeSet::new();

    for (name, decl) in &dormant.globals {
        if schema.globals.contains_key(name) {
            continue;
        }
        let owned_by_dormant_module = decl.owners.iter().any(|owner| {
            matches!(owner, EntryGlobalOwner::NamedModule(mod_name) if dormant_modules.contains(mod_name))
        });
        if extra_slots.contains_key(name) || owned_by_dormant_module {
            globals_to_merge.push((name, decl));
            for owner in &decl.owners {
                merged_owners.insert(owner.clone());
            }
            collect_type_symbol_ids(&decl.ty, &mut referenced_syms);
        }
    }

    let mut mods_to_merge = BTreeSet::new();
    for (idx, module) in dormant.modules.iter().enumerate() {
        if module_present_in_coords(module, coordinates) {
            continue;
        }
        let is_dormant_mod = module
            .name
            .as_deref()
            .is_some_and(|name| dormant_modules.contains(name));
        let owns_merged_global = merged_owners
            .iter()
            .any(|owner| module_matches_owner(module, owner));
        let owns_referenced_private = module
            .private_nominals
            .iter()
            .any(|(sym, _)| referenced_syms.contains(sym));
        if is_dormant_mod || owns_merged_global || owns_referenced_private {
            mods_to_merge.insert(idx);
        }
    }

    if globals_to_merge.is_empty() && mods_to_merge.is_empty() {
        return Ok(());
    }

    // Transitively include absent target modules referenced by merged modules'
    // function_targets or private nominals.
    loop {
        let prev = mods_to_merge.len();
        let snapshot: Vec<usize> = mods_to_merge.iter().copied().collect();
        for idx in snapshot {
            for &(_, target_mod, _) in &dormant.modules[idx].function_targets {
                if let Some(target) = dormant.modules.get(target_mod as usize)
                    && !module_present_in_coords(target, coordinates)
                {
                    mods_to_merge.insert(target_mod as usize);
                }
            }
        }
        if mods_to_merge.len() == prev {
            break;
        }
    }

    let mut interner = crate::SymbolInterner::from_manifest(coordinates.symbols.clone())
        .map_err(|error| EntryGlobalsError::InvalidSnapshot(error.to_string()))?;
    let mut sym_map = BTreeMap::<SymbolId, SymbolId>::new();

    // Allocate guaranteed-fresh canonical spellings for dormant private nominals
    // so they can never collide with active module-id-prefixed private nominals.
    for &idx in &mods_to_merge {
        let module = &dormant.modules[idx];
        let mod_label = module
            .name
            .as_deref()
            .or(module.source_path.as_deref())
            .unwrap_or("dormant");
        for (old_sym, decl_name) in &module.private_nominals {
            let base = format!("dormant::{mod_label}::{decl_name}");
            let mut candidate = base.clone();
            let mut suffix = 0usize;
            while interner.get(&candidate).is_some() {
                suffix += 1;
                candidate = format!("{base}#{suffix}");
            }
            let new_sym = interner.intern(&candidate);
            sym_map.insert(*old_sym, new_sym);
        }
    }

    let mut map_sym = |old_id: SymbolId| -> SymbolId {
        if let Some(&mapped) = sym_map.get(&old_id) {
            return mapped;
        }
        let Some(name) = dormant.symbols.resolve(old_id) else {
            return old_id;
        };
        let mapped = interner.intern(name);
        sym_map.insert(old_id, mapped);
        mapped
    };

    let base_mod_idx = coordinates.modules.len() as u32;
    let old_mod_to_new: BTreeMap<u32, u32> = mods_to_merge
        .iter()
        .enumerate()
        .map(|(offset, &old_idx)| (old_idx as u32, base_mod_idx + offset as u32))
        .collect();

    for &old_idx in &mods_to_merge {
        let mut module = dormant.modules[old_idx].clone();
        module.private_nominals = module
            .private_nominals
            .into_iter()
            .map(|(sym, decl_name)| (map_sym(sym), decl_name))
            .collect();
        module.function_targets = module
            .function_targets
            .into_iter()
            .filter_map(|(caller_sym, target_mod, target_sym)| {
                let &new_target_mod = old_mod_to_new.get(&target_mod)?;
                Some((map_sym(caller_sym), new_target_mod, map_sym(target_sym)))
            })
            .collect();
        coordinates.modules.push(module);
    }

    for (name, decl) in globals_to_merge {
        let mut merged = decl.clone();
        merged.ty = crate::contract::map_type_symbols(&merged.ty, &mut map_sym);
        schema.globals.insert(name.clone(), merged);
    }

    for (&old_sym, ty) in &dormant.nominal_types {
        let new_sym = map_sym(old_sym);
        let mapped = crate::contract::map_type_symbols(ty, &mut map_sym);
        insert_nominal_schema(&mut schema.nominal_types, new_sym, &mapped);
    }

    coordinates.symbols = interner.manifest();
    Ok(())
}

mod symbol_type_table {
    use std::collections::BTreeMap;

    use serde::{Deserialize, Serialize};

    use crate::{ScriptType, SymbolId};

    pub(super) fn serialize<S: serde::Serializer>(
        values: &BTreeMap<SymbolId, ScriptType>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        values.iter().collect::<Vec<_>>().serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<SymbolId, ScriptType>, D::Error> {
        let entries = Vec::<(SymbolId, ScriptType)>::deserialize(deserializer)?;
        let count = entries.len();
        let values: BTreeMap<_, _> = entries.into_iter().collect();
        if values.len() != count {
            return Err(serde::de::Error::custom(
                "duplicate nominal symbol in entry schema",
            ));
        }
        Ok(values)
    }
}
