//! Stable script/embedding ABI shared by the compiler, linker and register VM.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::{ScriptType, SymbolId, SymbolManifest};

mod value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct BuiltinId(pub u32);

/// Host-declared behavior, independent of callable types and capabilities.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NativeEffect {
    /// Computes a value using only its inputs.
    Pure,
    /// Reads external state synchronously; results are recorded for replay by default.
    Query,
    /// Mutates state or constructs commands synchronously.
    Effect,
    /// May suspend execution or transfer control, including resumed host requests.
    Control,
    /// Registers callable arguments for later event execution.
    EventHandler,
}

impl NativeEffect {
    pub fn default_replay_policy(self) -> NativeReplayPolicy {
        match self {
            Self::Query => NativeReplayPolicy::RecordResult,
            _ => NativeReplayPolicy::Execute,
        }
    }
}

/// Replay behavior is orthogonal to effects: ordinary mutations still reconstruct state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NativeReplayPolicy {
    Execute,
    RecordResult,
    /// Explicit opt-in for durable external writes that must not be repeated.
    Skip,
}

/// Type evidence preserved at a symbolic call site. A numeric literal can
/// adopt Float when the provider signature first becomes available at link time;
/// an already-bound Int cannot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArgumentType {
    pub ty: ScriptType,
    pub numeric_literal: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FunctionSignature {
    #[serde(default)]
    pub receiver: Option<ScriptType>,
    pub parameters: Vec<ScriptType>,
    /// Type accepted by every argument after the fixed parameter list.
    #[serde(default)]
    pub variadic: Option<ScriptType>,
    pub result: ScriptType,
    /// Compiler-checked structural auto-protocol bounds (`(type_param, protocol_name)`).
    #[serde(default)]
    pub auto_bounds: Vec<(SymbolId, String)>,
}

impl FunctionSignature {
    /// Free type parameters in declaration order (first occurrence). Native
    /// signatures use the same type variables and inference as script functions;
    /// no runtime type-name strings or UI-specific compiler rules are needed.
    pub fn type_parameters(&self) -> Vec<SymbolId> {
        fn collect(ty: &ScriptType, out: &mut Vec<SymbolId>) {
            use ScriptType::*;
            match ty {
                TypeParameter(id) => {
                    if !out.contains(id) {
                        out.push(*id);
                    }
                }
                Callable {
                    receiver,
                    parameters,
                    result,
                } => {
                    if let Some(receiver) = receiver {
                        collect(receiver, out);
                    }
                    for ty in parameters {
                        collect(ty, out);
                    }
                    collect(result, out);
                }
                Optional(ty) | List(ty) => collect(ty, out),
                TupleOf(types) | Union(types) => {
                    for ty in types {
                        collect(ty, out);
                    }
                }
                Map(key, value) => {
                    collect(key, out);
                    collect(value, out);
                }
                Record(fields) | PartialRecord(fields) => {
                    for ty in fields.values() {
                        collect(ty, out);
                    }
                }
                Struct {
                    arguments, fields, ..
                } => {
                    for ty in arguments {
                        collect(ty, out);
                    }
                    for ty in fields.values() {
                        collect(ty, out);
                    }
                }
                Enum {
                    arguments,
                    variants,
                    ..
                } => {
                    for ty in arguments {
                        collect(ty, out);
                    }
                    for ty in variants.values().flatten() {
                        collect(ty, out);
                    }
                }
                _ => {}
            }
        }
        let mut parameters = Vec::new();
        for ty in self
            .receiver
            .iter()
            .chain(&self.parameters)
            .chain(self.variadic.iter())
            .chain(std::iter::once(&self.result))
        {
            collect(ty, &mut parameters);
        }
        for (id, _) in &self.auto_bounds {
            if !parameters.contains(id) {
                parameters.push(*id);
            }
        }
        parameters
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StaticMemberKind {
    Method,
    Getter,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StaticMember {
    pub owner: SymbolId,
    pub name: SymbolId,
    pub builtin: BuiltinId,
    pub kind: StaticMemberKind,
}

// HSON object keys cannot preserve typed builtin IDs or selector tuples.
mod manifest_entries {
    use serde::{
        Deserialize, Deserializer, Serialize, Serializer,
        de::{SeqAccess, Visitor},
    };
    use std::{collections::BTreeMap, fmt, marker::PhantomData};

    pub(super) fn serialize<S: Serializer, K: Serialize + Ord, V: Serialize>(
        entries: &BTreeMap<K, V>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(entries.iter())
    }

    pub(super) fn deserialize<
        'de,
        D: Deserializer<'de>,
        K: Deserialize<'de> + Ord,
        V: Deserialize<'de>,
    >(
        deserializer: D,
    ) -> Result<BTreeMap<K, V>, D::Error> {
        struct Entries<K, V>(PhantomData<(K, V)>);
        impl<'de, K: Deserialize<'de> + Ord, V: Deserialize<'de>> Visitor<'de> for Entries<K, V> {
            type Value = BTreeMap<K, V>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a sequence of key-value pairs")
            }

            fn visit_seq<A: SeqAccess<'de>>(
                self,
                mut sequence: A,
            ) -> Result<Self::Value, A::Error> {
                let mut entries = BTreeMap::new();
                while let Some((key, value)) = sequence.next_element()? {
                    entries.insert(key, value);
                }
                Ok(entries)
            }
        }
        deserializer.deserialize_seq(Entries(PhantomData))
    }
}
// Keep the manifest's tuple-entry wire format while supporting borrowed
// owner/member lookups without constructing temporary String pairs.
mod selector_entries {
    use super::{BuiltinId, manifest_entries};
    use std::collections::BTreeMap;

    pub(super) fn serialize<S: serde::Serializer>(
        entries: &BTreeMap<String, BTreeMap<String, BuiltinId>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(entries.iter().flat_map(|(owner, methods)| {
            methods
                .iter()
                .map(move |(method, id)| ((owner, method), id))
        }))
    }

    pub(super) fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<String, BTreeMap<String, BuiltinId>>, D::Error> {
        let entries: BTreeMap<(String, String), BuiltinId> =
            manifest_entries::deserialize(deserializer)?;
        Ok(group(entries))
    }

    pub(super) fn group(
        entries: BTreeMap<(String, String), BuiltinId>,
    ) -> BTreeMap<String, BTreeMap<String, BuiltinId>> {
        let mut owners = BTreeMap::<_, BTreeMap<_, _>>::new();
        for ((owner, method), id) in entries {
            owners.entry(owner).or_default().insert(method, id);
        }
        owners
    }
}

mod shared_manifest_entries {
    use serde::{Deserialize, Serialize};
    use std::{collections::BTreeMap, sync::Arc};
    pub(super) fn serialize<S: serde::Serializer, K: Serialize + Ord, V: Serialize>(
        entries: &Arc<BTreeMap<K, V>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        super::manifest_entries::serialize(entries, serializer)
    }
    pub(super) fn deserialize<
        'de,
        D: serde::Deserializer<'de>,
        K: Deserialize<'de> + Ord,
        V: Deserialize<'de>,
    >(
        deserializer: D,
    ) -> Result<Arc<BTreeMap<K, V>>, D::Error> {
        super::manifest_entries::deserialize(deserializer).map(Arc::new)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct LiteralContracts {
    argument: usize,
    #[serde(default)]
    additional_literals: BTreeSet<usize>,
    callers: BTreeMap<String, BTreeMap<String, Arc<FunctionSignature>>>,
}

/// Derived lookup tables for `callable_name_candidates`; rebuilt lazily after
/// every manifest mutation and never part of manifest identity.
#[derive(Clone, Debug, Default)]
struct CallableIndex(std::sync::OnceLock<Arc<CallableNames>>);

#[derive(Debug, Default)]
struct CallableNames {
    by_name: std::collections::HashMap<String, BuiltinId>,
    by_id: BTreeMap<BuiltinId, String>,
}

impl PartialEq for CallableIndex {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for CallableIndex {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuiltinManifest {
    hash: u64,
    names: BTreeMap<String, BuiltinId>,
    #[serde(with = "selector_entries")]
    selectors: BTreeMap<String, BTreeMap<String, BuiltinId>>,
    operators: BTreeMap<String, BuiltinId>,
    #[serde(default)]
    symbols: SymbolManifest,
    #[serde(default, with = "manifest_entries")]
    signatures: BTreeMap<BuiltinId, FunctionSignature>,
    #[serde(default)]
    static_members: Vec<StaticMember>,
    #[serde(default)]
    globals: BTreeMap<String, ScriptType>,
    #[serde(default, with = "manifest_entries")]
    capabilities: BTreeMap<BuiltinId, String>,
    #[serde(default, with = "manifest_entries")]
    effects: BTreeMap<BuiltinId, NativeEffect>,
    #[serde(default, with = "manifest_entries")]
    replay_policies: BTreeMap<BuiltinId, NativeReplayPolicy>,
    #[serde(default)]
    statement_commits: BTreeSet<BuiltinId>,
    #[serde(default)]
    must_consume_types: BTreeMap<String, String>,
    #[serde(default)]
    removed_functions: BTreeMap<String, String>,
    #[serde(default)]
    removed_selectors: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(default, with = "manifest_entries")]
    migration_hints: BTreeMap<BuiltinId, String>,
    #[serde(default)]
    selector_migration_hints: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(default, with = "shared_manifest_entries")]
    literal_contracts: Arc<BTreeMap<BuiltinId, LiteralContracts>>,
    #[serde(default, with = "shared_manifest_entries")]
    overloads: Arc<BTreeMap<BuiltinId, Vec<FunctionSignature>>>,
    #[serde(default, with = "shared_manifest_entries")]
    foreign_nominals: Arc<BTreeMap<SymbolId, ScriptType>>,
    #[serde(default)]
    foreign_origins: Arc<BTreeMap<String, crate::contract::NominalOrigin>>,
    #[serde(default)]
    native_enums: Arc<BTreeMap<String, SymbolId>>,
    #[serde(skip)]
    caller_source: Option<String>,
    #[serde(skip)]
    callable_index: CallableIndex,
}

impl BuiltinManifest {
    pub fn new(entries: impl IntoIterator<Item = (impl Into<String>, BuiltinId)>) -> Self {
        Self::with_selectors(
            entries
                .into_iter()
                .map(|(name, id)| (name.into(), id))
                .collect(),
            BTreeMap::new(),
        )
    }

    pub fn with_selectors(
        names: BTreeMap<String, BuiltinId>,
        selectors: BTreeMap<(String, String), BuiltinId>,
    ) -> Self {
        Self::with_operators(names, selectors, BTreeMap::new())
    }

    pub fn with_operators(
        names: BTreeMap<String, BuiltinId>,
        selectors: BTreeMap<(String, String), BuiltinId>,
        operators: BTreeMap<String, BuiltinId>,
    ) -> Self {
        let mut value = Self {
            hash: 0,
            names,
            selectors: selector_entries::group(selectors),
            operators,
            symbols: SymbolManifest::default(),
            signatures: BTreeMap::new(),
            static_members: Vec::new(),
            globals: BTreeMap::new(),
            capabilities: BTreeMap::new(),
            effects: BTreeMap::new(),
            replay_policies: BTreeMap::new(),
            statement_commits: BTreeSet::new(),
            must_consume_types: BTreeMap::new(),
            removed_functions: BTreeMap::new(),
            removed_selectors: BTreeMap::new(),
            migration_hints: BTreeMap::new(),
            selector_migration_hints: BTreeMap::new(),
            literal_contracts: Arc::default(),
            overloads: Arc::default(),
            foreign_nominals: Arc::default(),
            foreign_origins: Arc::default(),
            native_enums: Arc::default(),
            caller_source: None,
            callable_index: CallableIndex::default(),
        };
        value.rehash();
        value
    }

    pub fn add_overload(&mut self, builtin: BuiltinId, signature: FunctionSignature) {
        Arc::make_mut(&mut self.overloads)
            .entry(builtin)
            .or_default()
            .push(signature);
        self.refresh_native_enums();
        self.rehash();
    }

    pub fn with_overloads(
        mut self,
        overloads: BTreeMap<BuiltinId, Vec<FunctionSignature>>,
    ) -> Self {
        self.overloads = Arc::new(overloads);
        self.refresh_native_enums();
        self.rehash();
        self
    }

    pub fn overloads(&self, builtin: BuiltinId) -> Option<&[FunctionSignature]> {
        self.overloads.get(&builtin).map(Vec::as_slice)
    }

    /// Require an exact host-supplied signature for a string-literal argument.
    /// No signature (or no caller scope) is a compile error, never an Any fallback.
    pub fn require_literal_contract(&mut self, builtin: BuiltinId, argument: usize) {
        Arc::make_mut(&mut self.literal_contracts)
            .entry(builtin)
            .and_modify(|entry| entry.argument = argument)
            .or_insert_with(|| LiteralContracts {
                argument,
                additional_literals: BTreeSet::new(),
                callers: BTreeMap::new(),
            });
        self.rehash();
    }

    /// Require another argument to be a string or enum literal, independent of
    /// which literal selects the precise signature.
    pub fn require_literal_argument(&mut self, builtin: BuiltinId, argument: usize) {
        Arc::make_mut(&mut self.literal_contracts)
            .get_mut(&builtin)
            .expect("declare the literal contract first")
            .additional_literals
            .insert(argument);
        self.rehash();
    }

    pub(crate) fn additional_literal_arguments(
        &self,
        builtin: BuiltinId,
    ) -> impl Iterator<Item = usize> + '_ {
        self.literal_contracts
            .get(&builtin)
            .into_iter()
            .flat_map(|entry| entry.additional_literals.iter().copied())
    }

    pub fn add_literal_contract(
        &mut self,
        caller: impl Into<String>,
        builtin: BuiltinId,
        literal: impl Into<String>,
        signature: impl Into<Arc<FunctionSignature>>,
    ) {
        Arc::make_mut(&mut self.literal_contracts)
            .get_mut(&builtin)
            .expect("declare the literal requirement first")
            .callers
            .entry(caller.into())
            .or_default()
            .insert(literal.into(), signature.into());
        self.refresh_native_enums();
        self.rehash();
    }

    /// Register a complete caller map with one fingerprint update. Reuse one Arc
    /// per precise signature across all callers of the same target.
    pub fn add_literal_contracts(
        &mut self,
        contracts: impl IntoIterator<Item = (String, BuiltinId, String, Arc<FunctionSignature>)>,
    ) {
        let entries = Arc::make_mut(&mut self.literal_contracts);
        for (caller, builtin, literal, signature) in contracts {
            entries
                .get_mut(&builtin)
                .expect("declare the literal requirement first")
                .callers
                .entry(caller)
                .or_default()
                .insert(literal, signature);
        }
        self.refresh_native_enums();
        self.rehash();
    }

    pub fn literal_argument(&self, builtin: BuiltinId) -> Option<usize> {
        self.literal_contracts
            .get(&builtin)
            .map(|entry| entry.argument)
    }

    pub fn literal_signature(
        &self,
        caller: &str,
        builtin: BuiltinId,
        literal: &str,
    ) -> Option<&FunctionSignature> {
        self.literal_contracts
            .get(&builtin)?
            .callers
            .get(caller)?
            .get(literal)
            .map(AsRef::as_ref)
    }

    pub(crate) fn caller_source(&self) -> Option<&str> {
        self.caller_source.as_deref()
    }

    pub(crate) fn scoped_literal_signature(
        &self,
        builtin: BuiltinId,
        literal: &str,
    ) -> Option<&FunctionSignature> {
        self.literal_signature(self.caller_source.as_deref()?, builtin, literal)
    }

    /// The full contract catalog remains hashed, so every compiled module and
    /// runtime registry share one compatibility identity.
    pub fn for_source(&self, caller: impl Into<String>) -> Self {
        let mut scoped = self.clone();
        scoped.caller_source = Some(caller.into());
        scoped
    }

    pub fn with_contract_symbols(mut self, symbols: SymbolManifest) -> Self {
        assert!(
            symbols.symbols().starts_with(self.symbols.symbols()),
            "contract import must preserve existing native symbol IDs"
        );
        self.symbols = symbols;
        self.rehash();
        self
    }

    /// Import a portable signature and admit its nominal schemas without linking
    /// any defining executable. Lookup below is the authoritative admission list.
    pub fn import_contract(
        &mut self,
        contract: &crate::contract::FunctionContract,
    ) -> FunctionSignature {
        fn collect(ty: &ScriptType, schemas: &mut BTreeMap<SymbolId, ScriptType>) {
            use ScriptType as T;
            match ty {
                T::Struct {
                    name,
                    arguments,
                    fields,
                    ..
                } => {
                    schemas.insert(*name, ty.clone());
                    for ty in arguments.iter().chain(fields.values()) {
                        collect(ty, schemas);
                    }
                }
                T::Enum {
                    name,
                    arguments,
                    variants,
                } => {
                    schemas.insert(*name, ty.clone());
                    for ty in arguments.iter().chain(variants.values().flatten()) {
                        collect(ty, schemas);
                    }
                }
                T::Record(fields) | T::PartialRecord(fields) => {
                    for ty in fields.values() {
                        collect(ty, schemas);
                    }
                }
                T::TupleOf(types) | T::Union(types) => {
                    for ty in types {
                        collect(ty, schemas);
                    }
                }
                T::Optional(ty) | T::List(ty) => collect(ty, schemas),
                T::Map(key, value) => {
                    collect(key, schemas);
                    collect(value, schemas);
                }
                _ => {}
            }
        }
        let mut symbols = crate::SymbolInterner::from_manifest(self.symbols.clone())
            .expect("native symbols are unique");
        let signature = contract.import(&mut symbols);
        Arc::make_mut(&mut self.foreign_origins).extend(
            contract
                .nominal_origins()
                .iter()
                .map(|(name, origin)| (name.clone(), origin.clone())),
        );
        for ty in signature
            .receiver
            .iter()
            .chain(&signature.parameters)
            .chain(signature.variadic.iter())
            .chain(std::iter::once(&signature.result))
        {
            collect(ty, Arc::make_mut(&mut self.foreign_nominals));
        }
        self.symbols = symbols.manifest();
        self.refresh_native_enums();
        self.rehash();
        signature
    }

    pub fn foreign_nominal(&self, symbol: SymbolId) -> Option<&ScriptType> {
        self.foreign_nominals.get(&symbol)
    }

    pub fn foreign_nominals(&self) -> &BTreeMap<SymbolId, ScriptType> {
        &self.foreign_nominals
    }

    pub fn foreign_origins(&self) -> &BTreeMap<String, crate::contract::NominalOrigin> {
        &self.foreign_origins
    }

    /// Host enum schemas reserve their exact nominal declaration names, not
    /// value bindings, type parameters, or imported authored contracts.
    pub fn native_enum(&self, name: &str) -> Option<SymbolId> {
        self.native_enums.get(name).copied()
    }

    pub fn visit_enum_schemas<'a>(&'a self, mut visit: impl FnMut(&'a ScriptType)) {
        fn walk<'a>(ty: &'a ScriptType, visit: &mut impl FnMut(&'a ScriptType)) {
            use ScriptType as T;
            match ty {
                T::Enum {
                    arguments,
                    variants,
                    ..
                } => {
                    visit(ty);
                    for ty in arguments.iter().chain(variants.values().flatten()) {
                        walk(ty, visit);
                    }
                }
                T::Struct {
                    arguments, fields, ..
                } => {
                    for ty in arguments.iter().chain(fields.values()) {
                        walk(ty, visit);
                    }
                }
                T::Callable {
                    receiver,
                    parameters,
                    result,
                } => {
                    if let Some(receiver) = receiver {
                        walk(receiver, visit);
                    }
                    for ty in parameters {
                        walk(ty, visit);
                    }
                    walk(result, visit);
                }
                T::Optional(ty) | T::List(ty) => walk(ty, visit),
                T::TupleOf(types) | T::Union(types) => {
                    for ty in types {
                        walk(ty, visit);
                    }
                }
                T::Map(key, value) => {
                    walk(key, visit);
                    walk(value, visit);
                }
                T::Record(fields) | T::PartialRecord(fields) => {
                    for ty in fields.values() {
                        walk(ty, visit);
                    }
                }
                _ => {}
            }
        }
        let literal_signatures = self
            .literal_contracts
            .values()
            .flat_map(|entry| entry.callers.values())
            .flat_map(|literals| literals.values().map(AsRef::as_ref));
        let overload_signatures = self
            .overloads
            .values()
            .flat_map(|list| list.iter());
        for signature in self
            .signatures
            .values()
            .chain(literal_signatures)
            .chain(overload_signatures)
        {
            for ty in signature
                .receiver
                .iter()
                .chain(&signature.parameters)
                .chain(signature.variadic.iter())
                .chain(std::iter::once(&signature.result))
            {
                walk(ty, &mut visit);
            }
        }
        for ty in self.globals.values() {
            walk(ty, &mut visit);
        }
    }

    fn refresh_native_enums(&mut self) {
        let mut names = BTreeSet::new();
        self.visit_enum_schemas(|ty| {
            if let ScriptType::Enum { name, .. } = ty {
                names.insert(*name);
            }
        });
        self.native_enums = Arc::new(
            names
                .into_iter()
                .filter(|name| !self.foreign_nominals.contains_key(name))
                .map(|name| {
                    (
                        self.symbols
                            .resolve(name)
                            .expect("native enum requires a declared symbol")
                            .to_owned(),
                        name,
                    )
                })
                .collect(),
        );
    }

    pub fn with_type_metadata(
        mut self,
        symbols: SymbolManifest,
        signatures: BTreeMap<BuiltinId, FunctionSignature>,
        static_members: Vec<StaticMember>,
    ) -> Self {
        self.symbols = symbols;
        self.signatures = signatures;
        self.static_members = static_members;
        self.refresh_native_enums();
        self.rehash();
        self
    }

    /// Commit semantics affect executable identity; diagnostic wording does not.
    pub fn with_statement_commits(mut self, commits: BTreeSet<BuiltinId>) -> Self {
        self.statement_commits = commits;
        self.rehash();
        self
    }

    pub fn with_migration_metadata(
        mut self,
        functions: BTreeMap<String, String>,
        selectors: BTreeMap<String, BTreeMap<String, String>>,
        hints: BTreeMap<BuiltinId, String>,
    ) -> Self {
        self.removed_functions = functions;
        self.removed_selectors = selectors;
        self.migration_hints = hints;
        self
    }

    pub fn with_selector_migration_hints(
        mut self,
        hints: BTreeMap<String, BTreeMap<String, String>>,
    ) -> Self {
        self.selector_migration_hints = hints;
        self
    }

    pub fn selector_migration_hint(&self, owner: &str, selector: &str) -> Option<&str> {
        self.selector_migration_hints
            .get(owner)
            .and_then(|selectors| selectors.get(selector))
            .map(String::as_str)
    }

    pub fn with_must_consume_types(mut self, types: BTreeMap<String, String>) -> Self {
        self.must_consume_types = types;
        self
    }

    pub fn must_consume_types(&self) -> &BTreeMap<String, String> {
        &self.must_consume_types
    }

    pub fn must_consume_message(&self, type_name: &str) -> Option<&str> {
        self.must_consume_types.get(type_name).map(String::as_str)
    }

    pub fn statement_commits(&self) -> &BTreeSet<BuiltinId> {
        &self.statement_commits
    }

    pub fn removed_function(&self, name: &str) -> Option<&str> {
        self.removed_functions.get(name).map(String::as_str)
    }

    pub fn removed_selector(&self, owner: &str, name: &str) -> Option<&str> {
        self.removed_selectors
            .get(owner)
            .and_then(|selectors| selectors.get(name))
            .map(String::as_str)
    }

    pub fn migration_hint(&self, builtin: BuiltinId) -> Option<&str> {
        self.migration_hints.get(&builtin).map(String::as_str)
    }

    pub fn with_globals(mut self, globals: BTreeMap<String, ScriptType>) -> Self {
        self.globals = globals;
        self.refresh_native_enums();
        self.rehash();
        self
    }

    /// Refine existing typed native signatures using authenticated host declarations.
    /// Effects, capabilities and callable identities are unchanged.
    pub fn with_signatures(
        mut self,
        signatures: impl IntoIterator<Item = (BuiltinId, FunctionSignature)>,
    ) -> Self {
        for (builtin, signature) in signatures {
            assert!(
                self.signatures.contains_key(&builtin),
                "signature refinement requires a typed native"
            );
            self.signatures.insert(builtin, signature);
        }
        self.refresh_native_enums();
        self.rehash();
        self
    }

    /// Requirements are supplied by the embedding, never by user source.
    pub fn with_capabilities(mut self, capabilities: BTreeMap<BuiltinId, String>) -> Self {
        self.capabilities = capabilities;
        self.rehash();
        self
    }
    pub fn required_capability(&self, builtin: BuiltinId) -> Option<&str> {
        self.capabilities.get(&builtin).map(String::as_str)
    }

    /// Low-level manifests may omit declarations; missing metadata never implies purity.
    pub fn with_effects(mut self, effects: BTreeMap<BuiltinId, NativeEffect>) -> Self {
        self.effects = effects;
        self.rehash();
        self
    }

    /// Stores explicit overrides; undeclared overrides do not imply an effect.
    pub fn with_replay_policies(
        mut self,
        replay_policies: BTreeMap<BuiltinId, NativeReplayPolicy>,
    ) -> Self {
        self.replay_policies = replay_policies;
        self.rehash();
        self
    }

    pub fn effect(&self, builtin: BuiltinId) -> Option<NativeEffect> {
        self.effects.get(&builtin).copied()
    }

    pub fn replay_policy(&self, builtin: BuiltinId) -> Option<NativeReplayPolicy> {
        self.replay_policies.get(&builtin).copied().or_else(|| {
            self.effect(builtin)
                .map(NativeEffect::default_replay_policy)
        })
    }

    pub fn globals(&self) -> &BTreeMap<String, ScriptType> {
        &self.globals
    }
    pub fn static_members(&self) -> &[StaticMember] {
        &self.static_members
    }
    pub fn hash(&self) -> u64 {
        self.hash
    }
    pub fn resolve(&self, name: &str) -> Option<BuiltinId> {
        self.names.get(name).copied()
    }
    pub fn resolve_selector(&self, selector: &str, method: &str) -> Option<BuiltinId> {
        self.selectors.get(selector)?.get(method).copied()
    }
    pub fn has_selector(&self, selector: &str) -> bool {
        self.selectors.contains_key(selector)
    }
    pub fn names(&self) -> impl Iterator<Item = (&str, BuiltinId)> {
        self.names.iter().map(|(name, &id)| (name.as_str(), id))
    }
    pub fn selectors(&self) -> impl Iterator<Item = &str> {
        self.selectors.keys().map(String::as_str)
    }
    pub fn selectors_for(&self, selector: &str) -> Option<impl Iterator<Item = (&str, BuiltinId)>> {
        self.selectors
            .get(selector)
            .map(|methods| methods.iter().map(|(name, &id)| (name.as_str(), id)))
    }
    pub fn resolve_operator(&self, operator: &str) -> Option<BuiltinId> {
        self.operators.get(operator).copied()
    }
    pub fn symbols(&self) -> &SymbolManifest {
        &self.symbols
    }

    /// Compiler-only coordinate change. Dispatch, authority, provenance and the
    /// native ABI fingerprint remain those of the authenticated host manifest.
    pub(crate) fn admit_symbols<'a>(
        &'a self,
        symbols: &mut crate::SymbolInterner,
    ) -> std::borrow::Cow<'a, Self> {
        if self
            .symbols
            .symbols()
            .iter()
            .enumerate()
            .all(|(index, name)| symbols.get(name) == Some(SymbolId(index as u32)))
        {
            return std::borrow::Cow::Borrowed(self);
        }
        let mapping = self
            .symbols
            .symbols()
            .iter()
            .map(|name| symbols.intern_shared(name))
            .collect::<Vec<_>>();
        let map_type = |ty: &ScriptType| {
            crate::contract::map_type_symbols(ty, &mut |id| mapping[id.0 as usize])
        };
        let map_signature = |signature: &FunctionSignature| FunctionSignature {
            receiver: signature.receiver.as_ref().map(&map_type),
            parameters: signature.parameters.iter().map(&map_type).collect(),
            variadic: signature.variadic.as_ref().map(&map_type),
            result: map_type(&signature.result),
            auto_bounds: signature
                .auto_bounds
                .iter()
                .map(|(param, proto)| (mapping[param.0 as usize], proto.clone()))
                .collect(),
        };
        std::borrow::Cow::Owned(Self {
            hash: self.hash,
            symbols: symbols.manifest(),
            signatures: self
                .signatures
                .iter()
                .map(|(id, signature)| (*id, map_signature(signature)))
                .collect(),
            static_members: self
                .static_members
                .iter()
                .map(|member| StaticMember {
                    owner: mapping[member.owner.0 as usize],
                    name: mapping[member.name.0 as usize],
                    ..member.clone()
                })
                .collect(),
            globals: self
                .globals
                .iter()
                .map(|(name, ty)| (name.clone(), map_type(ty)))
                .collect(),
            overloads: Arc::new(
                self.overloads
                    .iter()
                    .map(|(id, list)| (*id, list.iter().map(&map_signature).collect()))
                    .collect(),
            ),
            literal_contracts: Arc::new(
                self.literal_contracts
                    .iter()
                    .map(|(id, entry)| {
                        (
                            *id,
                            LiteralContracts {
                                argument: entry.argument,
                                additional_literals: entry.additional_literals.clone(),
                                callers: entry
                                    .callers
                                    .iter()
                                    .map(|(caller, literals)| {
                                        (
                                            caller.clone(),
                                            literals
                                                .iter()
                                                .map(|(literal, signature)| {
                                                    (
                                                        literal.clone(),
                                                        Arc::new(map_signature(signature)),
                                                    )
                                                })
                                                .collect(),
                                        )
                                    })
                                    .collect(),
                            },
                        )
                    })
                    .collect(),
            ),
            foreign_nominals: Arc::new(
                self.foreign_nominals
                    .iter()
                    .map(|(id, ty)| (mapping[id.0 as usize], map_type(ty)))
                    .collect(),
            ),
            native_enums: Arc::new(
                self.native_enums
                    .iter()
                    .map(|(name, id)| (name.clone(), mapping[id.0 as usize]))
                    .collect(),
            ),
            foreign_origins: self.foreign_origins.clone(),
            names: self.names.clone(),
            selectors: self.selectors.clone(),
            operators: self.operators.clone(),
            capabilities: self.capabilities.clone(),
            effects: self.effects.clone(),
            replay_policies: self.replay_policies.clone(),
            statement_commits: self.statement_commits.clone(),
            must_consume_types: self.must_consume_types.clone(),
            removed_functions: self.removed_functions.clone(),
            removed_selectors: self.removed_selectors.clone(),
            migration_hints: self.migration_hints.clone(),
            selector_migration_hints: self.selector_migration_hints.clone(),
            caller_source: self.caller_source.clone(),
            callable_index: CallableIndex::default(),
        })
    }
    pub fn signature(&self, builtin: BuiltinId) -> Option<&FunctionSignature> {
        self.signatures.get(&builtin)
    }
    pub fn resolve_static_method(&self, name: &str) -> Result<&StaticMember, &'static str> {
        self.resolve_static(name, StaticMemberKind::Method)
    }
    pub fn resolve_getter(&self, name: &str) -> Result<&StaticMember, &'static str> {
        self.resolve_static(name, StaticMemberKind::Getter)
    }
    pub fn resolve_static_method_for(&self, owner: SymbolId, name: &str) -> Option<&StaticMember> {
        self.resolve_static_for(owner, name, StaticMemberKind::Method)
    }
    pub fn resolve_getter_for(&self, owner: SymbolId, name: &str) -> Option<&StaticMember> {
        self.resolve_static_for(owner, name, StaticMemberKind::Getter)
    }
    fn resolve_static_for(
        &self,
        owner: SymbolId,
        name: &str,
        kind: StaticMemberKind,
    ) -> Option<&StaticMember> {
        let name = self.symbols.find(name)?;
        self.static_members
            .iter()
            .find(|member| member.owner == owner && member.name == name && member.kind == kind)
    }
    fn resolve_static(
        &self,
        name: &str,
        kind: StaticMemberKind,
    ) -> Result<&StaticMember, &'static str> {
        let symbol = self.symbols.find(name).ok_or("unknown")?;
        let mut found = self
            .static_members
            .iter()
            .filter(|member| member.name == symbol && member.kind == kind);
        let value = found.next().ok_or("unknown")?;
        if found.next().is_some() {
            Err("ambiguous")
        } else {
            Ok(value)
        }
    }
    fn callable_names(&self) -> &CallableNames {
        self.callable_index.0.get_or_init(|| {
            let mut names = CallableNames::default();
            // Candidates are ordered by precedence: the first spelling wins.
            for (name, id) in self.callable_name_candidates() {
                names.by_id.entry(id).or_insert_with(|| name.clone());
                names.by_name.entry(name).or_insert(id);
            }
            Arc::new(names)
        })
    }
    pub fn callable_name(&self, builtin: BuiltinId) -> Option<String> {
        self.callable_names().by_id.get(&builtin).cloned()
    }
    pub fn resolve_callable(&self, name: &str) -> Option<BuiltinId> {
        self.callable_names().by_name.get(name).copied()
    }
    pub fn callable_name_candidates(&self) -> impl Iterator<Item = (String, BuiltinId)> + '_ {
        self.names
            .iter()
            .map(|(name, id)| (name.clone(), *id))
            .chain(self.selectors.iter().flat_map(|(owner, methods)| {
                methods
                    .iter()
                    .map(move |(name, id)| (format!("{owner}.{name}"), *id))
            }))
            .chain(
                self.operators
                    .iter()
                    .map(|(name, id)| (format!("operator {name}"), *id)),
            )
            .chain(self.static_members.iter().map(|member| {
                (
                    format!(
                        "{}.{}",
                        self.symbols.resolve(member.owner).unwrap_or("<unknown>"),
                        self.symbols.resolve(member.name).unwrap_or("<unknown>")
                    ),
                    member.builtin,
                )
            }))
    }
    fn rehash(&mut self) {
        self.callable_index = CallableIndex::default();
        let mut hash = 0xcbf2_9ce4_8422_2325;
        for (name, id) in self.callable_name_candidates() {
            for byte in name.bytes().chain(id.0.to_le_bytes()) {
                hash = hash_byte(hash, byte);
            }
        }
        for symbol in self.symbols.symbols() {
            for byte in symbol.bytes() {
                hash = hash_byte(hash, byte);
            }
        }
        for (id, signature) in &self.signatures {
            for byte in
                id.0.to_le_bytes()
                    .into_iter()
                    .chain(format!("{signature:?}").bytes())
            {
                hash = hash_byte(hash, byte);
            }
        }
        for (name, ty) in &self.globals {
            for byte in name.bytes().chain(format!("{ty:?}").bytes()) {
                hash = hash_byte(hash, byte);
            }
        }
        for (id, capability) in &self.capabilities {
            for byte in
                id.0.to_le_bytes()
                    .into_iter()
                    .chain((capability.len() as u64).to_le_bytes())
                    .chain(capability.bytes())
            {
                hash = hash_byte(hash, byte);
            }
        }
        for (id, effect) in &self.effects {
            hash = hash_byte(hash, 0xe0);
            for byte in id.0.to_le_bytes() {
                hash = hash_byte(hash, byte);
            }
            hash = hash_byte(
                hash,
                match effect {
                    NativeEffect::Pure => 0,
                    NativeEffect::Query => 1,
                    NativeEffect::Effect => 2,
                    NativeEffect::Control => 3,
                    NativeEffect::EventHandler => 4,
                },
            );
        }
        for (id, policy) in &self.replay_policies {
            hash = hash_byte(hash, 0xe1);
            for byte in id.0.to_le_bytes() {
                hash = hash_byte(hash, byte);
            }
            hash = hash_byte(
                hash,
                match policy {
                    NativeReplayPolicy::Execute => 0,
                    NativeReplayPolicy::RecordResult => 1,
                    NativeReplayPolicy::Skip => 2,
                },
            );
        }
        for id in &self.statement_commits {
            hash = hash_byte(hash, 0xe2);
            for byte in id.0.to_le_bytes() {
                hash = hash_byte(hash, byte);
            }
        }
        for (name, symbol) in self.native_enums.iter() {
            hash = hash_byte(hash, 0xe3);
            for byte in (name.len() as u64)
                .to_le_bytes()
                .into_iter()
                .chain(name.bytes())
                .chain(symbol.0.to_le_bytes())
            {
                hash = hash_byte(hash, byte);
            }
        }
        for byte in format!(
            "{:?}{:?}{:?}",
            self.literal_contracts, self.overloads, self.foreign_nominals
        )
        .bytes()
        {
            hash = hash_byte(hash, byte);
        }
        self.hash = hash;
    }
}

fn hash_byte(hash: u64, byte: u8) -> u64 {
    (hash ^ u64::from(byte)).wrapping_mul(0x1000_0000_01b3)
}

/// Translatable rich text evaluated at a TextTemplate literal. `captures`
/// holds exactly the scalar `#env` values the source reads, keyed by dotted
/// path (`player.name`) and frozen when the literal was evaluated.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TemplateValue {
    pub source: String,
    pub captures: std::sync::Arc<BTreeMap<String, Value>>,
    /// Resolved translation key (auto-hashed or `#id[key]`). Last, so older encodings
    /// without it still decode.
    #[serde(default)]
    pub id: Option<String>,
}

impl From<String> for TemplateValue {
    fn from(source: String) -> Self {
        Self {
            source,
            id: None,
            captures: Default::default(),
        }
    }
}

impl From<&str> for TemplateValue {
    fn from(source: &str) -> Self {
        source.to_owned().into()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Object(crate::ObjectId),
    Unit,
    /// A script `Optional<T>`. Keeping the discriminant explicit preserves
    /// `.some(.none)` and makes snapshots independent of pointer niches.
    Optional(Option<Box<Value>>),
    /// HSON's untyped null value. Executable HKS lowers `null` to
    /// `Optional(None)` instead.
    Null,
    Uninitialized,
    Ellipsis,
    Bool(bool),
    Int(i64),
    UInt(u64),
    Number(f64),
    Percent(f64),
    Duration(crate::ScriptDuration),
    String(String),
    TextTemplate(TemplateValue),
    Symbol(String),
    Selector(String),
    Module(String),
    Function {
        /// Linker module owning this function. Constants start unbound and are
        /// qualified when they cross a linked VM/native boundary.
        module: Option<u32>,
        symbol: SymbolId,
    },
    Closure {
        /// Reified type arguments captured from the enclosing invocation.
        type_bindings: Vec<(SymbolId, crate::ScriptType)>,
        /// Portable captures at an embedding boundary. Live VM closures use
        /// the execution heap and leave this empty.
        objects: Option<Box<crate::ObjectHeap>>,
        /// Runtime linker module owning `region`. Generic single-module VMs
        /// leave this unset; `LinkedVm` binds it before a closure crosses a
        /// module or native boundary.
        module: Option<u32>,
        region: u32,
        captures: Vec<Value>,
    },
    Typed {
        type_id: SymbolId,
        value: Box<Value>,
    },
    Handle {
        type_id: u32,
        id: u64,
    },
    Task(u64),
    Tuple(Vec<Value>),
    List(Vec<Value>),
    Map(crate::IndexMap<String, Value>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct BuiltinCall {
    pub builtin: BuiltinId,
    pub receiver: Option<Value>,
    pub arguments: Vec<CallArgument>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CallArgument {
    pub label: Option<String>,
    pub value: Value,
}

impl Value {
    /// Borrow object identities without cloning values or following heap edges.
    pub fn visit_object_roots(
        &self,
        visit: &mut (impl FnMut(crate::ObjectId) + ?Sized),
    ) -> Result<(), crate::VmError> {
        crate::objects::graph::admit(self)?;
        crate::value_heap::visit_value_objects(self, visit);
        Ok(())
    }

    /// Admit an owned-value graph before a caller clones or reserves its payload.
    pub fn admitted_bytes(&self) -> Result<usize, crate::VmError> {
        Ok(crate::objects::graph::admit_work(self)?.bytes)
    }
}
