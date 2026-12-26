//! Typed registration and dispatch for embedding-owned HKS functions.
//!
//! Registries contain Rust functions and deliberately are not serializable. Bytecode and
//! snapshots only retain [`BuiltinId`] values plus the manifest hash.
//!
//! Typed functions, selectors, and operators retain their inferred signatures.
//! Text-template adapters preserve both source text and lexical captures; hosts
//! must evaluate the template before consuming its source as display text.
//! Every registration requires an explicit [`NativeEffect`]. Query results are
//! recorded by default; durable writes may opt into [`NativeReplayPolicy::Skip`].

use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fmt,
    marker::PhantomData,
};

use crate::{
    runtime::{
        BuiltinCall, BuiltinId, BuiltinManifest, FunctionSignature, NativeAuthoringMeta,
        NativeEffect, NativeParamAuthoringMeta, NativeReplayPolicy, StaticMember,
        StaticMemberKind, TemplateValue, Value,
    },
    symbol::{SymbolId, SymbolInterner},
};

type NativeResult = Result<Value, NativeError>;

/// Uninhabited Rust counterpart of the script bottom type.
#[derive(Debug)]
pub enum Never {}

impl IntoHksValue for Never {
    fn into_hks_value(self) -> Value {
        match self {}
    }
}

impl HksScriptType for Never {
    fn hks_script_type<C>(_registry: &mut NativeRegistry<C>) -> crate::ScriptType {
        crate::ScriptType::Never
    }
}
type NativeThunk<C> = dyn Fn(&mut C, &[Value]) -> NativeResult + Send + Sync + 'static;
type RawNativeThunk<C> = dyn Fn(&mut C, &BuiltinCall) -> NativeResult + Send + Sync + 'static;

struct EnumArgumentChecks {
    positions: Vec<usize>,
    variadic: bool,
}

pub struct NativeRegistry<C> {
    names: BTreeMap<String, BuiltinId>,
    selectors: BTreeMap<(String, String), BuiltinId>,
    operators: BTreeMap<String, BuiltinId>,
    functions: BTreeMap<BuiltinId, Box<NativeThunk<C>>>,
    raw_functions: BTreeMap<BuiltinId, Box<RawNativeThunk<C>>>,
    symbols: SymbolInterner,
    signatures: BTreeMap<BuiltinId, FunctionSignature>,
    overloads: BTreeMap<BuiltinId, Vec<FunctionSignature>>,
    enum_argument_checks: BTreeMap<BuiltinId, EnumArgumentChecks>,
    static_members: Vec<StaticMember>,
    globals: BTreeMap<String, crate::ScriptType>,
    capabilities: BTreeMap<BuiltinId, String>,
    effects: BTreeMap<BuiltinId, NativeEffect>,
    replay_policies: BTreeMap<BuiltinId, NativeReplayPolicy>,
    callable_names: BTreeMap<BuiltinId, String>,
    statement_commits: BTreeSet<BuiltinId>,
    must_consume_types: BTreeMap<String, String>,
    removed_functions: BTreeMap<String, String>,
    removed_selectors: BTreeMap<String, BTreeMap<String, String>>,
    migration_hints: BTreeMap<BuiltinId, String>,
    selector_migration_hints: BTreeMap<String, BTreeMap<String, String>>,
    authoring_metadata: BTreeMap<BuiltinId, NativeAuthoringMeta>,
}

impl<C> Default for NativeRegistry<C> {
    fn default() -> Self {
        Self::new()
    }
}

impl<C> NativeRegistry<C> {
    pub fn new() -> Self {
        Self {
            names: BTreeMap::new(),
            selectors: BTreeMap::new(),
            operators: BTreeMap::new(),
            functions: BTreeMap::new(),
            raw_functions: BTreeMap::new(),
            symbols: SymbolInterner::new(),
            signatures: BTreeMap::new(),
            overloads: BTreeMap::new(),
            static_members: Vec::new(),
            enum_argument_checks: BTreeMap::new(),
            globals: BTreeMap::new(),
            capabilities: BTreeMap::new(),
            effects: BTreeMap::new(),
            replay_policies: BTreeMap::new(),
            callable_names: BTreeMap::new(),
            statement_commits: BTreeSet::new(),
            must_consume_types: BTreeMap::new(),
            removed_functions: BTreeMap::new(),
            removed_selectors: BTreeMap::new(),
            migration_hints: BTreeMap::new(),
            selector_migration_hints: BTreeMap::new(),
            authoring_metadata: BTreeMap::new(),
        }
    }

    /// Canonical identity used by replay traces, without allocating during dispatch.
    pub fn name(&self, builtin: BuiltinId) -> Option<&str> {
        self.callable_names.get(&builtin).map(String::as_str)
    }

    /// Protect every alias of this native function with the same capability.
    pub fn require_capability(
        &mut self,
        builtin: BuiltinId,
        capability: impl Into<String>,
    ) -> Result<(), RegistrationError> {
        if !self.functions.contains_key(&builtin) {
            return Err(RegistrationError::UnknownBuiltin(builtin));
        }
        self.capabilities.insert(builtin, capability.into());
        Ok(())
    }

    pub fn required_capability(&self, builtin: BuiltinId) -> Option<&str> {
        self.capabilities.get(&builtin).map(String::as_str)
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

    /// Overrides replay independently of the effect; unknown callables are rejected.
    pub fn set_replay_policy(
        &mut self,
        builtin: BuiltinId,
        policy: NativeReplayPolicy,
    ) -> Result<(), RegistrationError> {
        if !self.functions.contains_key(&builtin) {
            return Err(RegistrationError::UnknownBuiltin(builtin));
        }
        self.replay_policies.insert(builtin, policy);
        Ok(())
    }

    pub fn define_type(&mut self, name: impl Into<String>) -> SymbolId {
        let name: String = name.into();
        self.symbols.intern(name)
    }

    pub fn define_global(
        &mut self,
        name: impl Into<String>,
        ty: crate::ScriptType,
    ) -> Result<(), RegistrationError> {
        match self.globals.entry(name.into()) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(ty);
                Ok(())
            }
            std::collections::btree_map::Entry::Occupied(entry) => {
                Err(RegistrationError::DuplicateName(entry.key().clone()))
            }
        }
    }

    pub fn signature(&self, builtin: BuiltinId) -> Option<&FunctionSignature> {
        self.signatures.get(&builtin)
    }

    /// Marks a registered nominal type as an ephemeral builder that must be explicitly consumed
    /// (rather than silently dropped as an expression statement or unconsumed local binding).
    pub fn set_must_consume_type(
        &mut self,
        type_name: impl Into<String>,
        diagnostic: impl Into<String>,
    ) {
        self.must_consume_types
            .insert(type_name.into(), diagnostic.into());
    }

    /// Marks an already typed callable as the unique commit for its input type.
    pub fn set_statement_commit(&mut self, builtin: BuiltinId) -> Result<(), RegistrationError> {
        if !self.functions.contains_key(&builtin) {
            return Err(RegistrationError::UnknownBuiltin(builtin));
        }
        let signature = self.signatures.get(&builtin).ok_or_else(|| {
            RegistrationError::InvalidMetadata("commit requires a typed signature".into())
        })?;
        self.validate_commit(builtin, signature)?;
        if !self.statement_commits.insert(builtin) {
            return Err(RegistrationError::InvalidMetadata(
                "duplicate statement commit".into(),
            ));
        }
        Ok(())
    }

    fn validate_commit(
        &self,
        builtin: BuiltinId,
        signature: &FunctionSignature,
    ) -> Result<(), RegistrationError> {
        let input = match (&signature.receiver, signature.parameters.as_slice()) {
            (Some(input), []) | (None, [input]) => input,
            _ => {
                return Err(RegistrationError::InvalidMetadata(
                    "commit requires a receiver without parameters or one free parameter".into(),
                ));
            }
        };
        if signature.variadic.is_some()
            || !concrete_commit_type(input)
            || !concrete_commit_type(&signature.result)
            || matches!(input, crate::ScriptType::Unit | crate::ScriptType::Never)
        {
            return Err(RegistrationError::InvalidMetadata(
                "commit input and result must be concrete non-generic types".into(),
            ));
        }
        if signature.result != crate::ScriptType::Unit
            && contains_commit_type(&signature.result, input)
        {
            return Err(RegistrationError::InvalidMetadata(
                "commit result contains an ephemeral builder".into(),
            ));
        }
        for id in &self.statement_commits {
            if *id == builtin {
                continue;
            }
            let other = &self.signatures[id];
            let other_input = other.receiver.as_ref().or_else(|| other.parameters.first());
            if (other.result != crate::ScriptType::Unit
                && contains_commit_type(
                    &signature.result,
                    other_input.expect("validated commit input"),
                ))
                || (signature.result != crate::ScriptType::Unit
                    && contains_commit_type(&other.result, input))
            {
                return Err(RegistrationError::InvalidMetadata(
                    "commit result contains an ephemeral builder".into(),
                ));
            }
            if other_input == Some(input) {
                return Err(RegistrationError::InvalidMetadata(
                    "conflicting statement commit input".into(),
                ));
            }
        }
        Ok(())
    }

    fn is_removed_name(&self, canonical: &str) -> bool {
        self.removed_functions.contains_key(canonical)
            || self.removed_selectors.iter().any(|(owner, selectors)| {
                canonical
                    .strip_prefix(owner)
                    .and_then(|tail| tail.strip_prefix('.'))
                    .is_some_and(|name| selectors.contains_key(name))
            })
    }

    /// Records a removed spelling without registering an executable alias.
    pub fn removed_function(
        &mut self,
        old: &str,
        replacement: &str,
    ) -> Result<(), RegistrationError> {
        validate_migration_text(old, replacement)?;
        if self.callable_names.values().any(|name| name == old)
            || self.is_removed_name(old)
            || self
                .selector_migration_hints
                .iter()
                .any(|(owner, selectors)| {
                    old.strip_prefix(owner)
                        .and_then(|tail| tail.strip_prefix('.'))
                        .is_some_and(|selector| selectors.contains_key(selector))
                })
        {
            return Err(RegistrationError::DuplicateName(old.into()));
        }
        self.removed_functions
            .insert(old.into(), replacement.into());
        Ok(())
    }

    pub fn removed_selector(
        &mut self,
        owner: &str,
        old: &str,
        replacement: &str,
    ) -> Result<(), RegistrationError> {
        validate_migration_text(owner, replacement)?;
        validate_migration_text(old, replacement)?;
        let canonical = format!("{owner}.{old}");
        if self.callable_names.values().any(|name| name == &canonical)
            || self.is_removed_name(&canonical)
            || self
                .selector_migration_hints
                .get(owner)
                .is_some_and(|selectors| selectors.contains_key(old))
        {
            return Err(RegistrationError::DuplicateName(format!("{owner}.{old}")));
        }
        if let Some(selectors) = self.removed_selectors.get_mut(owner) {
            selectors.insert(old.into(), replacement.into());
        } else {
            self.removed_selectors.insert(
                owner.into(),
                BTreeMap::from([(old.into(), replacement.into())]),
            );
        }
        Ok(())
    }

    pub fn set_migration_hint(
        &mut self,
        builtin: BuiltinId,
        help: &str,
    ) -> Result<(), RegistrationError> {
        if !self.functions.contains_key(&builtin) {
            return Err(RegistrationError::UnknownBuiltin(builtin));
        }
        validate_migration_text("hint", help)?;
        if self.migration_hints.contains_key(&builtin) {
            return Err(RegistrationError::InvalidMetadata(
                "duplicate migration hint".into(),
            ));
        }
        self.migration_hints.insert(builtin, help.into());
        Ok(())
    }

    /// A diagnostic for a surviving receiver method whose old signature no
    /// longer matches. Script methods need not have been linked yet.
    pub fn set_selector_migration_hint(
        &mut self,
        owner: &str,
        selector: &str,
        help: &str,
    ) -> Result<(), RegistrationError> {
        validate_migration_text(owner, help)?;
        validate_migration_text(selector, help)?;
        let canonical = format!("{owner}.{selector}");
        if self.is_removed_name(&canonical)
            || self
                .selector_migration_hints
                .get(owner)
                .is_some_and(|selectors| selectors.contains_key(selector))
        {
            return Err(RegistrationError::InvalidMetadata(format!(
                "conflicting selector migration hint `{canonical}`"
            )));
        }
        if let Some(selectors) = self.selector_migration_hints.get_mut(owner) {
            selectors.insert(selector.into(), help.into());
        } else {
            self.selector_migration_hints.insert(
                owner.into(),
                BTreeMap::from([(selector.into(), help.into())]),
            );
        }
        Ok(())
    }

    pub fn set_signature(
        &mut self,
        builtin: BuiltinId,
        signature: FunctionSignature,
    ) -> Result<(), RegistrationError> {
        if !self.functions.contains_key(&builtin) {
            return Err(RegistrationError::UnknownBuiltin(builtin));
        }
        if self.statement_commits.contains(&builtin) {
            self.validate_commit(builtin, &signature)?;
        }
        self.insert_signature(builtin, signature);
        Ok(())
    }

    // Cache only the argument positions carrying genuine enum schemas. The
    // hot path borrows this metadata and never rebuilds a manifest or schema.
    fn insert_signature(&mut self, builtin: BuiltinId, signature: FunctionSignature) {
        let positions = signature
            .receiver
            .iter()
            .chain(&signature.parameters)
            .enumerate()
            .filter_map(|(index, ty)| contains_enum(ty).then_some(index))
            .collect::<Vec<_>>();
        let variadic = signature.variadic.as_ref().is_some_and(contains_enum);
        if positions.is_empty() && !variadic {
            self.enum_argument_checks.remove(&builtin);
        } else {
            self.enum_argument_checks.insert(
                builtin,
                EnumArgumentChecks {
                    positions,
                    variadic,
                },
            );
        }
        self.signatures.insert(builtin, signature);
    }

    pub fn add_overload(
        &mut self,
        builtin: BuiltinId,
        signature: FunctionSignature,
    ) -> Result<(), RegistrationError> {
        if !self.functions.contains_key(&builtin) && !self.raw_functions.contains_key(&builtin) {
            return Err(RegistrationError::UnknownBuiltin(builtin));
        }
        // Overloaded raw builtins decode their own variant arguments.
        self.enum_argument_checks.remove(&builtin);
        self.overloads.entry(builtin).or_default().push(signature);
        Ok(())
    }

    /// Attaches sidecar authoring metadata (parameter names, docs, UI ranges/subtypes)
    /// to a registered native callable without affecting [`BuiltinManifest::hash`].
    pub fn set_authoring_metadata(
        &mut self,
        builtin: BuiltinId,
        metadata: NativeAuthoringMeta,
    ) -> Result<(), RegistrationError> {
        if !self.functions.contains_key(&builtin) && !self.raw_functions.contains_key(&builtin) {
            return Err(RegistrationError::UnknownBuiltin(builtin));
        }
        self.authoring_metadata.insert(builtin, metadata);
        Ok(())
    }

    /// Convenience helper for raw native registrations to attach parameter names
    /// (`rust_ident` -> camelCase `external_label` + Title Case `display_label`).
    pub fn set_raw_param_names(
        &mut self,
        builtin: BuiltinId,
        rust_idents: impl IntoIterator<Item = impl Into<String>>,
    ) -> Result<(), RegistrationError> {
        if !self.functions.contains_key(&builtin) && !self.raw_functions.contains_key(&builtin) {
            return Err(RegistrationError::UnknownBuiltin(builtin));
        }
        let parameters = rust_idents
            .into_iter()
            .map(NativeParamAuthoringMeta::from_rust_ident)
            .collect();
        self.authoring_metadata
            .entry(builtin)
            .or_default()
            .parameters = parameters;
        Ok(())
    }

    /// Registers an overload together with its sidecar parameter authoring metadata.
    pub fn add_overload_with_params(
        &mut self,
        builtin: BuiltinId,
        signature: FunctionSignature,
        parameters: Vec<NativeParamAuthoringMeta>,
    ) -> Result<(), RegistrationError> {
        self.add_overload(builtin, signature)?;
        let overload_count = self.overloads.get(&builtin).map_or(0, Vec::len);
        let entry = self.authoring_metadata.entry(builtin).or_default();
        while entry.overload_parameters.len() + 1 < overload_count {
            entry.overload_parameters.push(Vec::new());
        }
        entry.overload_parameters.push(parameters);
        Ok(())
    }

    pub fn authoring_metadata(&self, builtin: BuiltinId) -> Option<&NativeAuthoringMeta> {
        self.authoring_metadata.get(&builtin)
    }

    pub fn set_signature_for(
        &mut self,
        name: &str,
        signature: FunctionSignature,
    ) -> Result<(), RegistrationError> {
        let builtin = self
            .names
            .get(name)
            .copied()
            .ok_or_else(|| RegistrationError::UnknownName(name.to_string()))?;
        self.set_signature(builtin, signature)
    }

    pub fn register_raw_fn<F>(
        &mut self,
        name: impl Into<String>,
        effect: NativeEffect,
        function: F,
    ) -> Result<BuiltinId, RegistrationError>
    where
        F: Fn(&mut C, &BuiltinCall) -> Result<Value, NativeError> + Send + Sync + 'static,
    {
        let name = name.into();
        let id = stable_builtin_id(&name);
        self.register_raw_fn_with_id(id, name, effect, function)?;
        Ok(id)
    }

    pub fn register_selector_raw_fn<F>(
        &mut self,
        selector: impl Into<String>,
        method: impl Into<String>,
        effect: NativeEffect,
        function: F,
    ) -> Result<BuiltinId, RegistrationError>
    where
        F: Fn(&mut C, &BuiltinCall) -> Result<Value, NativeError> + Send + Sync + 'static,
    {
        let selector = selector.into();
        let method = method.into();
        let id = stable_builtin_id(&format!("{selector}.{method}"));
        self.register_selector_raw_fn_with_id(id, selector, method, effect, function)?;
        Ok(id)
    }

    pub fn register_selector_fn<F, Args>(
        &mut self,
        selector: impl Into<String>,
        method: impl Into<String>,
        effect: NativeEffect,
        function: F,
    ) -> Result<BuiltinId, RegistrationError>
    where
        F: IntoNativeFunction<C, Args>,
    {
        let selector = selector.into();
        let method = method.into();
        let id = stable_builtin_id(&format!("{selector}.{method}"));
        self.register_selector_fn_with_id(id, selector, method, effect, function)?;
        Ok(id)
    }

    pub fn register_operator_raw_fn<F>(
        &mut self,
        operator: impl Into<String>,
        effect: NativeEffect,
        function: F,
    ) -> Result<BuiltinId, RegistrationError>
    where
        F: Fn(&mut C, &BuiltinCall) -> Result<Value, NativeError> + Send + Sync + 'static,
    {
        let operator = operator.into();
        let id = stable_builtin_id(&format!("operator {operator}"));
        self.register_operator_raw_fn_with_id(id, operator, effect, function)?;
        Ok(id)
    }

    pub fn register_operator_fn<F, Args>(
        &mut self,
        operator: impl Into<String>,
        effect: NativeEffect,
        function: F,
    ) -> Result<BuiltinId, RegistrationError>
    where
        F: IntoNativeFunction<C, Args>,
    {
        let operator = operator.into();
        let id = stable_builtin_id(&format!("operator {operator}"));
        self.register_operator_fn_with_id(id, operator, effect, function)?;
        Ok(id)
    }

    pub fn register_static_raw_fn<F>(
        &mut self,
        owner: SymbolId,
        name: impl Into<String>,
        signature: FunctionSignature,
        kind: StaticMemberKind,
        effect: NativeEffect,
        function: F,
    ) -> Result<BuiltinId, RegistrationError>
    where
        F: Fn(&mut C, &BuiltinCall) -> Result<Value, NativeError> + Send + Sync + 'static,
    {
        let name = name.into();
        let owner_name = self
            .symbols
            .resolve(owner)
            .ok_or(RegistrationError::UnknownType(owner))?;
        let id = stable_builtin_id(&format!("{owner_name}.{name}"));
        self.register_static_raw_fn_with_id(id, owner, name, signature, kind, effect, function)?;
        Ok(id)
    }

    fn register_static_raw_fn_with_id<F>(
        &mut self,
        id: BuiltinId,
        owner: SymbolId,
        name: impl Into<String>,
        signature: FunctionSignature,
        kind: StaticMemberKind,
        effect: NativeEffect,
        function: F,
    ) -> Result<(), RegistrationError>
    where
        F: Fn(&mut C, &BuiltinCall) -> Result<Value, NativeError> + Send + Sync + 'static,
    {
        let name = name.into();
        if self.symbols.resolve(owner).is_none() {
            return Err(RegistrationError::UnknownType(owner));
        }
        let owner_name = self.symbols.resolve(owner).expect("validated owner");
        if self.is_removed_name(&format!("{owner_name}.{name}")) {
            return Err(RegistrationError::DuplicateName(format!(
                "{owner_name}.{name}"
            )));
        }
        if kind == StaticMemberKind::Getter && !signature.parameters.is_empty() {
            return Err(RegistrationError::GetterHasParameters(name));
        }
        if let Some(existing) = self.name_for_id(id) {
            return Err(RegistrationError::DuplicateId {
                id,
                existing,
                attempted: name,
            });
        }
        let name_id = self.symbols.intern(name.clone());
        if self
            .static_members
            .iter()
            .any(|member| member.owner == owner && member.name == name_id)
        {
            return Err(RegistrationError::DuplicateName(format!(
                "{}.{}",
                self.symbols.resolve(owner).unwrap_or("<unknown>"),
                name
            )));
        }
        self.callable_names.insert(
            id,
            format!(
                "{}.{}",
                self.symbols.resolve(owner).expect("validated owner"),
                name
            ),
        );
        self.functions.insert(
            id,
            Box::new(move |_context, _| {
                unreachable!("raw functions are dispatched before typed thunks")
            }),
        );
        self.raw_functions.insert(id, Box::new(function));
        self.insert_signature(id, signature);
        self.effects.insert(id, effect);
        self.static_members.push(StaticMember {
            owner,
            name: name_id,
            builtin: id,
            kind,
        });
        Ok(())
    }

    /// Registers a function using an ID deterministically derived from its public name.
    ///
    pub fn register_fn<F, Args>(
        &mut self,
        name: impl Into<String>,
        effect: NativeEffect,
        function: F,
    ) -> Result<BuiltinId, RegistrationError>
    where
        F: IntoNativeFunction<C, Args>,
    {
        let name = name.into();
        let id = stable_builtin_id(&name);
        self.register_fn_with_id(id, name, effect, function)?;
        Ok(id)
    }

    fn register_fn_with_id<F, Args>(
        &mut self,
        id: BuiltinId,
        name: impl Into<String>,
        effect: NativeEffect,
        function: F,
    ) -> Result<(), RegistrationError>
    where
        F: IntoNativeFunction<C, Args>,
    {
        let name = name.into();
        if self.names.contains_key(&name) || self.is_removed_name(&name) {
            return Err(RegistrationError::DuplicateName(name));
        }
        if let Some(existing) = self.name_for_id(id) {
            return Err(RegistrationError::DuplicateId {
                id,
                existing,
                attempted: name,
            });
        }
        self.callable_names.insert(id, name.clone());
        self.names.insert(name, id);
        let signature = F::signature(self);
        self.insert_signature(id, signature);
        self.functions.insert(id, function.into_native_function());
        self.effects.insert(id, effect);
        Ok(())
    }

    /// Registers a low-level function that needs named-argument metadata or custom validation.
    fn register_raw_fn_with_id<F>(
        &mut self,
        id: BuiltinId,
        name: impl Into<String>,
        effect: NativeEffect,
        function: F,
    ) -> Result<(), RegistrationError>
    where
        F: Fn(&mut C, &BuiltinCall) -> Result<Value, NativeError> + Send + Sync + 'static,
    {
        let name = name.into();
        if self.names.contains_key(&name) || self.is_removed_name(&name) {
            return Err(RegistrationError::DuplicateName(name));
        }
        if let Some(existing) = self.name_for_id(id) {
            return Err(RegistrationError::DuplicateId {
                id,
                existing,
                attempted: name,
            });
        }
        self.callable_names.insert(id, name.clone());
        self.names.insert(name, id);
        self.functions.insert(
            id,
            Box::new(move |_context, _| {
                unreachable!("raw functions are dispatched before typed thunks")
            }),
        );
        self.raw_functions.insert(id, Box::new(function));
        self.effects.insert(id, effect);
        Ok(())
    }

    fn register_selector_raw_fn_with_id<F>(
        &mut self,
        id: BuiltinId,
        selector: impl Into<String>,
        method: impl Into<String>,
        effect: NativeEffect,
        function: F,
    ) -> Result<(), RegistrationError>
    where
        F: Fn(&mut C, &BuiltinCall) -> Result<Value, NativeError> + Send + Sync + 'static,
    {
        let key = (selector.into(), method.into());
        if self.selectors.contains_key(&key)
            || self.is_removed_name(&format!("{}.{}", key.0, key.1))
        {
            return Err(RegistrationError::DuplicateName(format!(
                "{}.{}",
                key.0, key.1
            )));
        }
        if let Some(existing) = self.name_for_id(id) {
            return Err(RegistrationError::DuplicateId {
                id,
                existing,
                attempted: format!("{}.{}", key.0, key.1),
            });
        }
        self.callable_names
            .insert(id, format!("{}.{}", key.0, key.1));
        self.selectors.insert(key, id);
        self.functions.insert(
            id,
            Box::new(move |_context, _| {
                unreachable!("raw functions are dispatched before typed thunks")
            }),
        );
        self.raw_functions.insert(id, Box::new(function));
        self.effects.insert(id, effect);
        Ok(())
    }

    fn register_selector_fn_with_id<F, Args>(
        &mut self,
        id: BuiltinId,
        selector: impl Into<String>,
        method: impl Into<String>,
        effect: NativeEffect,
        function: F,
    ) -> Result<(), RegistrationError>
    where
        F: IntoNativeFunction<C, Args>,
    {
        let key = (selector.into(), method.into());
        if self.selectors.contains_key(&key)
            || self.is_removed_name(&format!("{}.{}", key.0, key.1))
        {
            return Err(RegistrationError::DuplicateName(format!(
                "{}.{}",
                key.0, key.1
            )));
        }
        if let Some(existing) = self.name_for_id(id) {
            return Err(RegistrationError::DuplicateId {
                id,
                existing,
                attempted: format!("{}.{}", key.0, key.1),
            });
        }
        self.callable_names
            .insert(id, format!("{}.{}", key.0, key.1));
        self.selectors.insert(key, id);
        let signature = F::signature(self);
        self.insert_signature(id, signature);
        self.functions.insert(id, function.into_native_function());
        self.effects.insert(id, effect);
        Ok(())
    }

    fn register_operator_fn_with_id<F, Args>(
        &mut self,
        id: BuiltinId,
        operator: impl Into<String>,
        effect: NativeEffect,
        function: F,
    ) -> Result<(), RegistrationError>
    where
        F: IntoNativeFunction<C, Args>,
    {
        let operator = operator.into();
        self.validate_operator(id, &operator)?;
        self.callable_names
            .insert(id, format!("operator {operator}"));
        self.operators.insert(operator, id);
        let signature = F::signature(self);
        self.insert_signature(id, signature);
        self.functions.insert(id, function.into_native_function());
        self.effects.insert(id, effect);
        Ok(())
    }

    fn register_operator_raw_fn_with_id<F>(
        &mut self,
        id: BuiltinId,
        operator: impl Into<String>,
        effect: NativeEffect,
        function: F,
    ) -> Result<(), RegistrationError>
    where
        F: Fn(&mut C, &BuiltinCall) -> Result<Value, NativeError> + Send + Sync + 'static,
    {
        let operator = operator.into();
        self.validate_operator(id, &operator)?;
        self.callable_names
            .insert(id, format!("operator {operator}"));
        self.operators.insert(operator, id);
        self.functions.insert(
            id,
            Box::new(move |_context, _| {
                unreachable!("raw functions are dispatched before typed thunks")
            }),
        );
        self.raw_functions.insert(id, Box::new(function));
        self.effects.insert(id, effect);
        Ok(())
    }

    fn validate_operator(&self, id: BuiltinId, operator: &str) -> Result<(), RegistrationError> {
        if self.operators.contains_key(operator)
            || self.is_removed_name(&format!("operator {operator}"))
        {
            return Err(RegistrationError::DuplicateName(format!(
                "operator {operator}"
            )));
        }
        if let Some(existing) = self.name_for_id(id) {
            return Err(RegistrationError::DuplicateId {
                id,
                existing,
                attempted: format!("operator {operator}"),
            });
        }
        Ok(())
    }

    pub fn manifest(&self) -> BuiltinManifest {
        BuiltinManifest::with_operators(
            self.names.clone(),
            self.selectors.clone(),
            self.operators.clone(),
        )
        .with_type_metadata(
            self.symbols.manifest(),
            self.signatures.clone(),
            self.static_members.clone(),
        )
        .with_globals(self.globals.clone())
        .with_capabilities(self.capabilities.clone())
        .with_effects(self.effects.clone())
        .with_replay_policies(self.replay_policies.clone())
        .with_statement_commits(self.statement_commits.clone())
        .with_must_consume_types(self.must_consume_types.clone())
        .with_migration_metadata(
            self.removed_functions.clone(),
            self.removed_selectors.clone(),
            self.migration_hints.clone(),
        )
        .with_selector_migration_hints(self.selector_migration_hints.clone())
        .with_overloads(self.overloads.clone())
        .with_authoring_metadata(self.authoring_metadata.clone())
    }

    pub fn call(&self, context: &mut C, call: &BuiltinCall) -> NativeResult {
        if let Some(checks) = self.enum_argument_checks.get(&call.builtin) {
            let signature = &self.signatures[&call.builtin];
            for &index in &checks.positions {
                let (ty, value) = if signature.receiver.is_some() && index == 0 {
                    (
                        signature.receiver.as_ref().expect("cached receiver"),
                        call.receiver.as_ref(),
                    )
                } else {
                    let index = index - usize::from(signature.receiver.is_some());
                    (
                        &signature.parameters[index],
                        call.arguments.get(index).map(|argument| &argument.value),
                    )
                };
                if let Some(value) = value
                    && !enum_value_matches(value, ty)
                {
                    return Err(NativeError::TypeMismatch("registered enum argument"));
                }
            }
            if checks.variadic {
                let ty = signature.variadic.as_ref().expect("cached variadic schema");
                for argument in call.arguments.iter().skip(signature.parameters.len()) {
                    if !enum_value_matches(&argument.value, ty) {
                        return Err(NativeError::TypeMismatch("registered enum argument"));
                    }
                }
            }
        }
        if let Some(function) = self.raw_functions.get(&call.builtin) {
            return function(context, call);
        }
        let function = self
            .functions
            .get(&call.builtin)
            .ok_or(NativeError::UnknownBuiltin(call.builtin))?;
        let include_receiver = self
            .signatures
            .get(&call.builtin)
            .is_none_or(|signature| signature.receiver.is_some());
        let mut values = call
            .receiver
            .iter()
            .filter(|_| include_receiver)
            .cloned()
            .chain(call.arguments.iter().map(|argument| argument.value.clone()))
            .collect::<Vec<_>>();
        if let Some(signature) = self.signatures.get(&call.builtin) {
            let expected = signature.parameters.len() + usize::from(signature.receiver.is_some());
            while values.len() < expected {
                values.push(Value::Optional(None));
            }
        }
        function(context, &values)
    }

    fn name_for_id(&self, id: BuiltinId) -> Option<String> {
        self.name(id).map(str::to_owned)
    }
}

fn contains_enum(ty: &crate::ScriptType) -> bool {
    use crate::ScriptType as T;
    match ty {
        T::Enum { .. } => true,
        T::Union(types) | T::TupleOf(types) => types.iter().any(contains_enum),
        T::Optional(inner) | T::List(inner) => contains_enum(inner),
        T::Record(fields) | T::PartialRecord(fields) | T::Struct { fields, .. } => {
            fields.values().any(contains_enum)
        }
        T::Map(_, value) => contains_enum(value),
        _ => false,
    }
}

// Object references belong to the caller's heap; dispatch must not invent a
// heap or dereference them. Exported values are checked without copying them.
fn enum_value_matches(value: &Value, ty: &crate::ScriptType) -> bool {
    use crate::ScriptType as T;
    if matches!(value, Value::Object(_)) {
        return true;
    }
    match (ty, value) {
        (T::Enum { name, variants, .. }, Value::Typed { type_id, value }) if name == type_id => {
            let Value::Tuple(fields) = value.as_ref() else {
                return false;
            };
            let Some(Value::Symbol(tag)) = fields.first() else {
                return false;
            };
            let Some(types) = variants.get(tag) else {
                return false;
            };
            fields.len() == types.len() + 1
                && fields[1..]
                    .iter()
                    .zip(types)
                    .all(|(value, ty)| enum_value_matches(value, ty))
        }
        (T::Enum { .. }, _) => false,
        (T::Union(types), value) => types.iter().any(|ty| enum_value_matches(value, ty)),
        (T::Optional(_), Value::Optional(None) | Value::Null) => true,
        (T::Optional(inner), Value::Optional(Some(value))) => enum_value_matches(value, inner),
        (T::Optional(inner), value) => enum_value_matches(value, inner),
        (T::List(inner), Value::List(values)) => {
            values.iter().all(|value| enum_value_matches(value, inner))
        }
        (T::TupleOf(types), Value::Tuple(values)) => {
            types.len() == values.len()
                && values
                    .iter()
                    .zip(types)
                    .all(|(value, ty)| enum_value_matches(value, ty))
        }
        (T::Record(fields) | T::PartialRecord(fields), Value::Map(values)) => {
            values.iter().all(|(name, value)| {
                fields
                    .get(name)
                    .is_none_or(|ty| enum_value_matches(value, ty))
            })
        }
        (T::Struct { fields, .. }, Value::Typed { value, .. }) => {
            let Value::Map(values) = value.as_ref() else {
                return false;
            };
            values.iter().all(|(name, value)| {
                fields
                    .get(name)
                    .is_none_or(|ty| enum_value_matches(value, ty))
            })
        }
        (T::Map(_, inner), Value::Map(values)) => values
            .values()
            .all(|value| enum_value_matches(value, inner)),
        // Preserve erased Any/host-handle/callable behavior. Primitive shape
        // matching is needed to distinguish non-enum alternatives of a union.
        _ => crate::vm::exported_value_matches(value, ty).unwrap_or(false),
    }
}

fn validate_migration_text(name: &str, help: &str) -> Result<(), RegistrationError> {
    if name.trim().is_empty()
        || name != name.trim()
        || name.chars().any(char::is_control)
        || help.trim().is_empty()
        || help.contains('\0')
    {
        return Err(RegistrationError::InvalidMetadata(
            "invalid migration metadata".into(),
        ));
    }
    Ok(())
}

fn contains_commit_type(ty: &crate::ScriptType, builder: &crate::ScriptType) -> bool {
    use crate::ScriptType::*;
    if ty == builder {
        return true;
    }
    match ty {
        Optional(ty) | List(ty) => contains_commit_type(ty, builder),
        Callable {
            receiver,
            parameters,
            result,
        } => {
            receiver
                .as_deref()
                .is_some_and(|ty| contains_commit_type(ty, builder))
                || parameters
                    .iter()
                    .any(|ty| contains_commit_type(ty, builder))
                || contains_commit_type(result, builder)
        }
        TupleOf(types) | Union(types) => types.iter().any(|ty| contains_commit_type(ty, builder)),
        Map(key, value) => {
            contains_commit_type(key, builder) || contains_commit_type(value, builder)
        }
        Record(fields) | PartialRecord(fields) => {
            fields.values().any(|ty| contains_commit_type(ty, builder))
        }
        Struct {
            arguments, fields, ..
        } => arguments
            .iter()
            .chain(fields.values())
            .any(|ty| contains_commit_type(ty, builder)),
        Enum {
            arguments,
            variants,
            ..
        } => arguments
            .iter()
            .chain(variants.values().flatten())
            .any(|ty| contains_commit_type(ty, builder)),
        _ => false,
    }
}

fn concrete_commit_type(ty: &crate::ScriptType) -> bool {
    use crate::ScriptType::*;
    match ty {
        Any | Ellipsis | TypeParameter(_) | Function | Tuple => false,
        Optional(ty) | List(ty) => concrete_commit_type(ty),
        Callable {
            receiver,
            parameters,
            result,
        } => {
            receiver.as_deref().is_none_or(concrete_commit_type)
                && parameters.iter().all(concrete_commit_type)
                && concrete_commit_type(result)
        }
        TupleOf(types) | Union(types) => types.iter().all(concrete_commit_type),
        Map(key, value) => concrete_commit_type(key) && concrete_commit_type(value),
        Record(fields) | PartialRecord(fields) => fields.values().all(concrete_commit_type),
        Struct {
            arguments, fields, ..
        } => {
            arguments.iter().all(concrete_commit_type) && fields.values().all(concrete_commit_type)
        }
        Enum {
            arguments,
            variants,
            ..
        } => {
            arguments.iter().all(concrete_commit_type)
                && variants.values().flatten().all(concrete_commit_type)
        }
        _ => true,
    }
}

/// Stable across registration order and process runs. Collisions are rejected by the registry.
pub fn stable_builtin_id(name: &str) -> BuiltinId {
    let hash = name.bytes().fold(0x811c_9dc5_u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    });
    BuiltinId(hash)
}

pub trait FromHksValue: Sized {
    fn from_hks_value(value: &Value) -> Result<Self, NativeError>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectorValue(pub String);

impl FromHksValue for SelectorValue {
    fn from_hks_value(value: &Value) -> Result<Self, NativeError> {
        match value {
            Value::Selector(selector) => Ok(Self(selector.clone())),
            _ => Err(NativeError::TypeMismatch("selector")),
        }
    }
}

/// First-class module reference carrying a canonical fully-qualified module name.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ModuleValue(pub String);

impl FromHksValue for ModuleValue {
    fn from_hks_value(value: &Value) -> Result<Self, NativeError> {
        match value {
            Value::Module(name) => Ok(Self(name.clone())),
            _ => Err(NativeError::TypeMismatch("Module")),
        }
    }
}

impl IntoHksValue for ModuleValue {
    fn into_hks_value(self) -> Value {
        Value::Module(self.0)
    }
}

impl HksScriptType for ModuleValue {
    fn hks_script_type<C>(_registry: &mut NativeRegistry<C>) -> crate::ScriptType {
        crate::ScriptType::Module
    }
}

/// A save-safe script closure passed to embedding functions.
///
/// It contains bytecode region identifiers and captured script values; no Rust
/// function pointer or host address enters [`Value`]. The embedding decides
/// when and how to schedule it.
#[derive(Clone, Debug, PartialEq)]
pub struct HksClosure {
    pub type_bindings: Vec<(crate::SymbolId, crate::ScriptType)>,
    pub objects: Option<Box<crate::ObjectHeap>>,
    pub module: Option<u32>,
    pub region: u32,
    pub captures: Vec<Value>,
}

/// A save-safe callable reference to either script bytecode or a captured
/// closure. It never contains a Rust function pointer.
#[derive(Clone, Debug, PartialEq)]
pub struct HksCallable(Value);

impl HksCallable {
    pub fn value(&self) -> &Value {
        &self.0
    }

    pub fn into_value(self) -> Value {
        self.0
    }
}

impl FromHksValue for HksCallable {
    fn from_hks_value(value: &Value) -> Result<Self, NativeError> {
        match value {
            Value::Function { .. } | Value::Closure { .. } => Ok(Self(value.clone())),
            _ => Err(NativeError::TypeMismatch("function")),
        }
    }
}

impl IntoHksValue for HksCallable {
    fn into_hks_value(self) -> Value {
        self.0
    }
}

impl HksScriptType for HksCallable {
    fn hks_script_type<C>(_registry: &mut NativeRegistry<C>) -> crate::ScriptType {
        crate::ScriptType::Function
    }
}

impl FromHksValue for HksClosure {
    fn from_hks_value(value: &Value) -> Result<Self, NativeError> {
        match value {
            Value::Closure {
                type_bindings,
                objects,
                module,
                region,
                captures,
            } => Ok(Self {
                type_bindings: type_bindings.clone(),
                objects: objects.clone(),
                module: *module,
                region: *region,
                captures: captures.clone(),
            }),
            _ => Err(NativeError::TypeMismatch("function")),
        }
    }
}

impl IntoHksValue for HksClosure {
    fn into_hks_value(self) -> Value {
        Value::Closure {
            type_bindings: self.type_bindings,
            objects: self.objects,
            module: self.module,
            region: self.region,
            captures: self.captures,
        }
    }
}

impl HksScriptType for HksClosure {
    fn hks_script_type<C>(_registry: &mut NativeRegistry<C>) -> crate::ScriptType {
        crate::ScriptType::Function
    }
}

/// A statically typed expression captured for lazy evaluation by an embedding.
///
/// Its payload is ordinary save-safe closure bytecode. The generic VM does not
/// know what "reactive" means; the embedding decides when to evaluate it.
#[derive(Clone, Debug, PartialEq)]
pub struct HksBinding<T> {
    getter: HksCallable,
    setter: Option<HksCallable>,
    marker: PhantomData<fn() -> T>,
}

/// A native parameter which accepts either an immediate `T` or an explicit
/// HKS `Binding<T>`. This keeps static builder calls concise while allowing
/// callers to pass reactive getter/setter closures when needed.
#[derive(Clone, Debug, PartialEq)]
pub enum HksBindable<T> {
    Value(T),
    Binding(HksBinding<T>),
}

impl<T: FromHksValue> FromHksValue for HksBindable<T> {
    fn from_hks_value(value: &Value) -> Result<Self, NativeError> {
        if matches!(
            value,
            Value::Function { .. } | Value::Closure { .. } | Value::Tuple(_)
        ) {
            HksBinding::from_hks_value(value).map(Self::Binding)
        } else {
            T::from_hks_value(value).map(Self::Value)
        }
    }
}

impl<T: HksScriptType> HksScriptType for HksBindable<T> {
    fn hks_script_type<C>(registry: &mut NativeRegistry<C>) -> crate::ScriptType {
        let value = T::hks_script_type(registry);
        crate::ScriptType::Union(vec![
            value.clone(),
            crate::ScriptType::Callable {
                receiver: None,
                parameters: Vec::new(),
                result: Box::new(value),
            },
        ])
    }
}

impl<T> HksBinding<T> {
    pub fn getter(&self) -> &HksCallable {
        &self.getter
    }

    pub fn setter(&self) -> Option<&HksCallable> {
        self.setter.as_ref()
    }
}

impl<T> FromHksValue for HksBinding<T> {
    fn from_hks_value(value: &Value) -> Result<Self, NativeError> {
        let (getter, setter) = match value {
            Value::Function { .. } | Value::Closure { .. } => {
                (HksCallable::from_hks_value(value)?, None)
            }
            Value::Tuple(values) if values.len() == 2 => (
                HksCallable::from_hks_value(&values[0])?,
                Some(HksCallable::from_hks_value(&values[1])?),
            ),
            _ => return Err(NativeError::TypeMismatch("binding")),
        };
        Ok(Self {
            getter,
            setter,
            marker: PhantomData,
        })
    }
}

impl<T: HksScriptType> HksScriptType for HksBinding<T> {
    fn hks_script_type<C>(registry: &mut NativeRegistry<C>) -> crate::ScriptType {
        crate::ScriptType::Callable {
            receiver: None,
            parameters: Vec::new(),
            result: Box::new(T::hks_script_type(registry)),
        }
    }
}

pub trait IntoHksValue {
    fn into_hks_value(self) -> Value;
}

/// Maps a Rust native API type to the compiler-visible HKS type.
pub trait HksScriptType {
    fn hks_script_type<C>(registry: &mut NativeRegistry<C>) -> crate::ScriptType;
}

pub trait HksNativeType: Sized {
    const HKS_TYPE_NAME: &'static str;

    fn encode_hks_payload(self) -> Value;
    fn decode_hks_payload(value: &Value) -> Result<Self, NativeError>;

    fn into_hks_typed(self, type_id: SymbolId) -> Value {
        Value::Typed {
            type_id,
            value: Box::new(self.encode_hks_payload()),
        }
    }
}

impl FromHksValue for Value {
    fn from_hks_value(value: &Value) -> Result<Self, NativeError> {
        Ok(value.clone())
    }
}

impl HksScriptType for Value {
    fn hks_script_type<C>(_registry: &mut NativeRegistry<C>) -> crate::ScriptType {
        crate::ScriptType::Any
    }
}

impl IntoHksValue for Value {
    fn into_hks_value(self) -> Value {
        self
    }
}

impl FromHksValue for String {
    fn from_hks_value(value: &Value) -> Result<Self, NativeError> {
        match value {
            Value::String(value) => Ok(value.clone()),
            _ => Err(NativeError::TypeMismatch("string")),
        }
    }
}

impl IntoHksValue for String {
    fn into_hks_value(self) -> Value {
        Value::String(self)
    }
}

impl HksScriptType for String {
    fn hks_script_type<C>(_registry: &mut NativeRegistry<C>) -> crate::ScriptType {
        crate::ScriptType::String
    }
}

/// A lazy text template, including the lexical values needed for evaluation.
///
/// Captures may contain floating-point values, so equality is only partial.
#[derive(Clone, Debug, PartialEq)]
pub struct TextTemplate(pub TemplateValue);

impl FromHksValue for TextTemplate {
    fn from_hks_value(value: &Value) -> Result<Self, NativeError> {
        match value {
            Value::TextTemplate(value) => Ok(Self(value.clone())),
            // A computed String has no template expressions left to preserve and
            // is therefore a valid degenerate TextTemplate.
            Value::String(value) => Ok(Self(value.clone().into())),
            _ => Err(NativeError::TypeMismatch("TextTemplate")),
        }
    }
}

impl IntoHksValue for TextTemplate {
    fn into_hks_value(self) -> Value {
        Value::TextTemplate(self.0)
    }
}

impl HksScriptType for TextTemplate {
    fn hks_script_type<C>(_registry: &mut NativeRegistry<C>) -> crate::ScriptType {
        crate::ScriptType::TextTemplate
    }
}

impl FromHksValue for bool {
    fn from_hks_value(value: &Value) -> Result<Self, NativeError> {
        match value {
            Value::Bool(value) => Ok(*value),
            _ => Err(NativeError::TypeMismatch("bool")),
        }
    }
}

impl IntoHksValue for bool {
    fn into_hks_value(self) -> Value {
        Value::Bool(self)
    }
}

impl HksScriptType for bool {
    fn hks_script_type<C>(_registry: &mut NativeRegistry<C>) -> crate::ScriptType {
        crate::ScriptType::Bool
    }
}

impl FromHksValue for f64 {
    fn from_hks_value(value: &Value) -> Result<Self, NativeError> {
        match value {
            Value::Number(value) => Ok(*value),
            _ => Err(NativeError::TypeMismatch("number")),
        }
    }
}

impl IntoHksValue for f64 {
    fn into_hks_value(self) -> Value {
        Value::Number(self)
    }
}

impl HksScriptType for f64 {
    fn hks_script_type<C>(_registry: &mut NativeRegistry<C>) -> crate::ScriptType {
        crate::ScriptType::Float
    }
}

impl FromHksValue for crate::ScriptDuration {
    fn from_hks_value(value: &Value) -> Result<Self, NativeError> {
        match value {
            Value::Duration(value) => Ok(*value),
            _ => Err(NativeError::TypeMismatch("Duration")),
        }
    }
}

impl IntoHksValue for crate::ScriptDuration {
    fn into_hks_value(self) -> Value {
        Value::Duration(self)
    }
}

impl HksScriptType for crate::ScriptDuration {
    fn hks_script_type<C>(_registry: &mut NativeRegistry<C>) -> crate::ScriptType {
        crate::ScriptType::Duration
    }
}

impl FromHksValue for f32 {
    fn from_hks_value(value: &Value) -> Result<Self, NativeError> {
        f64::from_hks_value(value).map(|value| value as f32)
    }
}

impl IntoHksValue for f32 {
    fn into_hks_value(self) -> Value {
        Value::Number(f64::from(self))
    }
}

impl HksScriptType for f32 {
    fn hks_script_type<C>(_registry: &mut NativeRegistry<C>) -> crate::ScriptType {
        crate::ScriptType::Float
    }
}

macro_rules! impl_integer_value {
    ($variant:ident; $( $type:ty ),* $(,)?) => {
        $(
            impl FromHksValue for $type {
                fn from_hks_value(value: &Value) -> Result<Self, NativeError> {
                    let Value::$variant(value) = value else {
                        return Err(NativeError::TypeMismatch("integer"));
                    };
                    <$type>::try_from(*value).map_err(|_| NativeError::message(format!(
                            "number {value} is outside the range of {}",
                            stringify!($type),
                        )))
                }
            }

            impl IntoHksValue for $type {
                fn into_hks_value(self) -> Value {
                    Value::$variant(self.into())
                }
            }

            impl HksScriptType for $type {
                fn hks_script_type<C>(_registry: &mut NativeRegistry<C>) -> crate::ScriptType {
                    crate::ScriptType::$variant
                }
            }
        )*
    };
}

impl_integer_value!(Int; i8, i16, i32, i64);
impl_integer_value!(UInt; u8, u16, u32, u64);

impl IntoHksValue for () {
    fn into_hks_value(self) -> Value {
        Value::Unit
    }
}

impl FromHksValue for () {
    fn from_hks_value(value: &Value) -> Result<Self, NativeError> {
        match value {
            Value::Unit => Ok(()),
            _ => Err(NativeError::TypeMismatch("Unit")),
        }
    }
}

impl HksScriptType for () {
    fn hks_script_type<C>(_registry: &mut NativeRegistry<C>) -> crate::ScriptType {
        crate::ScriptType::Unit
    }
}

impl<T: HksScriptType> HksScriptType for Option<T> {
    fn hks_script_type<C>(registry: &mut NativeRegistry<C>) -> crate::ScriptType {
        crate::ScriptType::Optional(Box::new(T::hks_script_type(registry)))
    }
}

impl<T: FromHksValue> FromHksValue for Option<T> {
    fn from_hks_value(value: &Value) -> Result<Self, NativeError> {
        match value {
            Value::Optional(None) | Value::Null => Ok(None),
            Value::Optional(Some(value)) => T::from_hks_value(value).map(Some),
            value => T::from_hks_value(value).map(Some),
        }
    }
}

impl<T: IntoHksValue> IntoHksValue for Option<T> {
    fn into_hks_value(self) -> Value {
        Value::Optional(self.map(|value| Box::new(value.into_hks_value())))
    }
}

impl<T: HksScriptType> HksScriptType for Vec<T> {
    fn hks_script_type<C>(registry: &mut NativeRegistry<C>) -> crate::ScriptType {
        crate::ScriptType::List(Box::new(T::hks_script_type(registry)))
    }
}

impl<T: FromHksValue> FromHksValue for Vec<T> {
    fn from_hks_value(value: &Value) -> Result<Self, NativeError> {
        let Value::List(values) = value else {
            return Err(NativeError::TypeMismatch("List"));
        };
        values.iter().map(T::from_hks_value).collect()
    }
}

impl<T: IntoHksValue> IntoHksValue for Vec<T> {
    fn into_hks_value(self) -> Value {
        Value::List(self.into_iter().map(IntoHksValue::into_hks_value).collect())
    }
}

pub trait IntoNativeFunction<C, Args>: Send + Sync + 'static {
    fn signature(registry: &mut NativeRegistry<C>) -> FunctionSignature;
    fn into_native_function(self) -> Box<NativeThunk<C>>;
}

macro_rules! impl_native_function {
    ($count:expr; $( $type:ident $value:ident ),*) => {
        impl<C, F, R, $( $type, )*> IntoNativeFunction<C, ($( $type, )*)> for F
        where
            C: 'static,
            F: Fn(&mut C, $( $type ),*) -> Result<R, NativeError> + Send + Sync + 'static,
            R: IntoHksValue + HksScriptType,
            $( $type: FromHksValue + HksScriptType, )*
        {
            fn signature(registry: &mut NativeRegistry<C>) -> FunctionSignature {
                FunctionSignature {
                    receiver: None,
                    parameters: vec![$($type::hks_script_type(registry)),*],
                    variadic: None,
                    result: R::hks_script_type(registry),
                    auto_bounds: Vec::new(),
                }
            }
            fn into_native_function(self) -> Box<NativeThunk<C>> {
                Box::new(move |context, arguments| {
                    if arguments.len() != $count {
                        return Err(NativeError::Arity {
                            expected: $count,
                            actual: arguments.len(),
                        });
                    }
                    #[allow(unused_mut, unused_variables)]
                    let mut arguments = arguments.iter();
                    $(
                        let $value = $type::from_hks_value(
                            arguments.next().expect("arity was checked"),
                        )?;
                    )*
                    self(context, $( $value ),*).map(IntoHksValue::into_hks_value)
                })
            }
        }
    };
}

impl_native_function!(0;);
impl_native_function!(1; A a);
impl_native_function!(2; A a, B b);
impl_native_function!(3; A a, B b, D d);
impl_native_function!(4; A a, B b, D d, E e);
impl_native_function!(5; A a, B b, D d, E e, J j);
impl_native_function!(6; A a, B b, D d, E e, J j, K k);
impl_native_function!(7; A a, B b, D d, E e, J j, K k, L l);
impl_native_function!(8; A a, B b, D d, E e, J j, K k, L l, M m);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NativeError {
    UnknownBuiltin(BuiltinId),
    Arity {
        expected: usize,
        actual: usize,
    },
    TypeMismatch(&'static str),
    /// A nonblocking host query needs preparation before it can be retried.
    WouldBlock,
    Message(String),
}

impl NativeError {
    pub fn message(message: impl Into<String>) -> Self {
        Self::Message(message.into())
    }
}

impl fmt::Display for NativeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownBuiltin(id) => write!(formatter, "unknown builtin {id:?}"),
            Self::Arity { expected, actual } => {
                write!(formatter, "expected {expected} arguments, got {actual}")
            }
            Self::TypeMismatch(expected) => write!(formatter, "expected {expected}"),
            Self::WouldBlock => formatter.write_str("native query is not ready"),
            Self::Message(message) => formatter.write_str(message),
        }
    }
}

impl Error for NativeError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegistrationError {
    InvalidMetadata(String),
    DuplicateName(String),
    UnknownBuiltin(BuiltinId),
    UnknownName(String),
    UnknownType(SymbolId),
    GetterHasParameters(String),
    DuplicateId {
        id: BuiltinId,
        existing: String,
        attempted: String,
    },
}

impl fmt::Display for RegistrationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidMetadata(message) => {
                write!(formatter, "invalid native metadata: {message}")
            }
            Self::DuplicateName(name) => {
                write!(formatter, "native function `{name}` is already registered")
            }
            Self::UnknownBuiltin(id) => write!(formatter, "builtin {id:?} is not registered"),
            Self::UnknownName(name) => write!(formatter, "builtin `{name}` is not registered"),
            Self::UnknownType(id) => write!(formatter, "script type {id:?} is not registered"),
            Self::GetterHasParameters(name) => {
                write!(formatter, "getter `{name}` cannot declare parameters")
            }
            Self::DuplicateId {
                id,
                existing,
                attempted,
            } => write!(
                formatter,
                "builtin ID {id:?} is already used by `{existing}` and cannot be assigned to `{attempted}`"
            ),
        }
    }
}

impl Error for RegistrationError {}

#[cfg(test)]
mod integer_tests {
    use super::*;

    #[test]
    fn selector_manifests_preserve_exact_dispatch_after_portable_roundtrips() {
        let mut registry = NativeRegistry::<Vec<String>>::new();
        let mut expected = Vec::new();
        for (owner, member) in [
            ("Canvas", "show"),
            ("Canvas", "hide"),
            ("Canvas.Layer", "show"),
        ] {
            let name = format!("{owner}.{member}");
            let recorded = name.clone();
            let id = registry
                .register_selector_raw_fn(owner, member, NativeEffect::Effect, move |output, _| {
                    output.push(recorded.clone());
                    Ok(Value::Unit)
                })
                .expect("unique selector");
            expected.push((owner, member, id, name));
        }
        let manifest = registry.manifest();
        let text = crate::hson::to_vec(&manifest).expect("text manifest");
        let binary = crate::bhson::to_vec(&manifest).expect("binary manifest");
        let manifests: [BuiltinManifest; 2] = [
            crate::hson::from_slice(&text).expect("text roundtrip"),
            crate::bhson::from_slice(&binary).expect("binary roundtrip"),
        ];
        for decoded in manifests {
            assert_eq!(decoded.hash(), manifest.hash());
            let mut output = Vec::new();
            for (owner, member, id, _) in &expected {
                let builtin = decoded
                    .resolve_selector(owner, member)
                    .expect("exact selector");
                assert_eq!(builtin, *id);
                registry
                    .call(
                        &mut output,
                        &BuiltinCall {
                            builtin,
                            receiver: None,
                            arguments: Vec::new(),
                        },
                    )
                    .expect("dispatch");
            }
            assert_eq!(
                output,
                expected
                    .iter()
                    .map(|(_, _, _, name)| name.clone())
                    .collect::<Vec<_>>()
            );
            assert!(decoded.has_selector("Canvas"));
            assert!(decoded.has_selector("Canvas.Layer"));
            assert!(!decoded.has_selector("Can"));
            assert_eq!(decoded.resolve_selector("Canvas.Layer", "hide"), None);
            assert_eq!(decoded.resolve_selector("Canvas", "Layer.show"), None);
        }
    }

    #[test]
    fn receiver_commits_preserve_the_registered_call_shape() {
        let mut registry = NativeRegistry::<()>::new();
        let id = registry
            .register_selector_fn(
                "Int",
                "commit",
                NativeEffect::Pure,
                |_: &mut (), value: i64| -> Result<String, NativeError> { Ok(value.to_string()) },
            )
            .unwrap();
        registry
            .set_signature(
                id,
                FunctionSignature {
                    receiver: Some(crate::ScriptType::Int),
                    parameters: vec![],
                    variadic: None,
                    result: crate::ScriptType::String,
                    auto_bounds: Vec::new(),
                },
            )
            .unwrap();
        registry.set_statement_commit(id).unwrap();
        assert_eq!(
            registry
                .call(
                    &mut (),
                    &BuiltinCall {
                        builtin: id,
                        receiver: Some(Value::Int(7)),
                        arguments: vec![]
                    }
                )
                .unwrap(),
            Value::String("7".into())
        );
        let mut invalid = registry.signature(id).unwrap().clone();
        invalid.parameters.push(crate::ScriptType::Bool);
        assert!(registry.set_signature(id, invalid).is_err());
        let next = registry
            .register_raw_fn("next", NativeEffect::Pure, |_, _| Ok(Value::Unit))
            .unwrap();
        registry
            .set_signature(
                next,
                FunctionSignature {
                    receiver: None,
                    parameters: vec![crate::ScriptType::String],
                    variadic: None,
                    result: crate::ScriptType::Bool,
                    auto_bounds: Vec::new(),
                },
            )
            .unwrap();
        assert!(registry.set_statement_commit(next).is_err());
    }

    #[test]
    fn generic_native_receivers_contextually_type_callbacks_and_fluent_results() {
        use crate::ScriptType as T;
        let mut registry = NativeRegistry::<()>::new();
        let element = T::TypeParameter(registry.define_type("Element"));
        let list = T::List(Box::new(element.clone()));
        let callback = T::Callable {
            receiver: None,
            parameters: vec![element],
            result: Box::new(T::Unit),
        };
        for (name, receiver, parameters) in [
            ("visit", Some(list.clone()), vec![callback.clone()]),
            ("visitList", None, vec![list.clone(), callback]),
        ] {
            let id = registry
                .register_raw_fn(name, NativeEffect::Control, |_, _| Ok(Value::Unit))
                .expect("register");
            registry
                .set_signature(
                    id,
                    FunctionSignature {
                        receiver,
                        parameters,
                        variadic: None,
                        result: list.clone(),
                        auto_bounds: Vec::new(),
                    },
                )
                .expect("signature");
        }
        registry
            .register_fn(
                "print",
                NativeEffect::Effect,
                |_: &mut (), _: String| Ok(()),
            )
            .expect("register print");
        let first = registry
            .register_fn(
                "first",
                NativeEffect::Pure,
                |_: &mut (), values: Vec<Value>| {
                    values
                        .first()
                        .cloned()
                        .ok_or_else(|| NativeError::message("empty list"))
                },
            )
            .expect("register first");
        registry
            .set_signature(
                first,
                FunctionSignature {
                    receiver: Some(list.clone()),
                    parameters: vec![],
                    variadic: None,
                    result: match &list {
                        T::List(element) => (**element).clone(),
                        _ => unreachable!("list signature"),
                    },
                    auto_bounds: Vec::new(),
                },
            )
            .expect("first signature");
        let manifest = registry.manifest();
        for source in [
            r#"let names: List<String> = ["Alice"].visit { name -> print(name) }"#,
            r#"["Alice"].visit { name -> print(name) }.visit { name -> print(name) }"#,
            r#"visitList(["Alice"]) { name -> print(name) }"#,
            r#"visitList(["Alice"], { name -> print(name) })"#,
            r#"let numbers: List<Int> = [1].visit { value -> let n: Int = value }"#,
            r#"print(["Alice"].first())"#,
        ] {
            let syntax = crate::parse_program(source).expect("parse");
            crate::vm::compile_with_manifest(&syntax, 0, &manifest).expect(source);
        }
        for source in [
            r#"[1].visit { value -> print(value) }"#,
            r#"visitList([1]) { value -> print(value) }"#,
            r#"let values: List<Int> = ["Alice"].visit { value -> print(value) }"#,
            r#"["Alice"].visit<Int> { value -> () }"#,
            r#"1.visit { value: Int -> () }"#,
            r#"["Alice"].visit { value: Int -> () }"#,
            r#"let number: Int = ["Alice"].first()"#,
        ] {
            let syntax = crate::parse_program(source).expect("parse");
            assert!(
                crate::vm::compile_with_manifest(&syntax, 0, &manifest).is_err(),
                "{source}"
            );
        }
        let syntax = crate::parse_program(r#"["Alice"].first()"#).expect("parse");
        let code = crate::vm::compile_with_manifest(&syntax, 0, &manifest).expect("compile");
        let mut vm = crate::Vm::new(code).expect("VM");
        loop {
            match vm.step().expect("execute") {
                Some(crate::VmEvent::Call(call)) => {
                    let result = registry
                        .call(
                            &mut (),
                            &BuiltinCall {
                                builtin: first,
                                receiver: call.receiver,
                                arguments: call.arguments,
                            },
                        )
                        .expect("native receiver call");
                    assert_eq!(String::from_hks_value(&result).expect("string"), "Alice");
                    vm.resume(result).expect("resume");
                }
                Some(crate::VmEvent::Statement(_)) | None => {}
                Some(crate::VmEvent::Completed(_)) => break,
                event => panic!("unexpected event: {event:?}"),
            }
        }
    }

    #[test]
    fn typed_registration_preserves_signatures_and_duplicate_globals() {
        use crate::ScriptType as T;
        let mut registry = NativeRegistry::<()>::new();
        registry.define_global("value", T::UInt).expect("global");
        let before = registry.manifest();
        assert_eq!(
            registry.define_global("value", T::String),
            Err(RegistrationError::DuplicateName("value".into()))
        );
        assert_eq!(registry.manifest(), before);

        let selector = registry
            .register_selector_fn(
                "numbers",
                "next",
                NativeEffect::Pure,
                |_: &mut (), value: u32| Ok(value + 1),
            )
            .expect("selector");
        let operator = registry
            .register_operator_fn(
                ":",
                NativeEffect::Pure,
                |_: &mut (), left: String, right: TextTemplate| {
                    Ok(format!("{left}: {}", right.0.source))
                },
            )
            .expect("operator");
        assert_eq!(
            registry.signature(selector),
            Some(&FunctionSignature {
                receiver: None,
                parameters: vec![T::UInt],
                variadic: None,
                result: T::UInt,
                auto_bounds: Vec::new(),
            })
        );
        assert_eq!(
            registry.signature(operator),
            Some(&FunctionSignature {
                receiver: None,
                parameters: vec![T::String, T::TextTemplate],
                variadic: None,
                result: T::String,
                auto_bounds: Vec::new(),
            })
        );
        let manifest = registry.manifest();
        assert_eq!(manifest.signature(selector), registry.signature(selector));
        assert_eq!(manifest.signature(operator), registry.signature(operator));
        let syntax = crate::parse_program("let next_value: UInt = numbers.next(1)").expect("parse");
        crate::vm::compile_with_manifest(&syntax, 0, &manifest).expect("typed selector");
        let syntax = crate::parse_program("numbers.next(\"wrong\")").expect("parse");
        assert!(crate::vm::compile_with_manifest(&syntax, 0, &manifest).is_err());
        assert_eq!(
            registry
                .call(
                    &mut (),
                    &BuiltinCall {
                        builtin: selector,
                        receiver: Some(Value::Selector("numbers".into())),
                        arguments: vec![crate::CallArgument {
                            label: None,
                            value: Value::UInt(4),
                        }],
                    },
                )
                .expect("namespace receiver is not a typed argument"),
            Value::UInt(5)
        );
        let query = registry
            .register_raw_fn("query", NativeEffect::Query, |_, _| Ok(Value::Unit))
            .expect("raw query");
        let effect = registry
            .register_selector_raw_fn("state", "update", NativeEffect::Effect, |_, _| {
                Ok(Value::Unit)
            })
            .expect("raw selector");
        let control = registry
            .register_operator_raw_fn("->", NativeEffect::Control, |_, _| Ok(Value::Unit))
            .expect("raw operator");
        let handler = registry
            .register_fn("subscribe", NativeEffect::EventHandler, |_: &mut ()| Ok(()))
            .expect("typed function");
        assert_eq!(
            registry.replay_policy(query),
            Some(NativeReplayPolicy::RecordResult)
        );
        let original = registry.manifest();
        registry
            .set_replay_policy(effect, NativeReplayPolicy::Skip)
            .expect("override");
        let manifest = registry.manifest();
        assert_ne!(manifest.hash(), original.hash());
        assert_eq!(
            manifest.replay_policy(effect),
            Some(NativeReplayPolicy::Skip)
        );
        for (id, declared) in [
            (selector, NativeEffect::Pure),
            (operator, NativeEffect::Pure),
            (query, NativeEffect::Query),
            (effect, NativeEffect::Effect),
            (control, NativeEffect::Control),
            (handler, NativeEffect::EventHandler),
        ] {
            assert_eq!(registry.effect(id), Some(declared));
            assert_eq!(manifest.effect(id), Some(declared));
            assert_eq!(manifest.replay_policy(id), registry.replay_policy(id));
        }
        let unknown = stable_builtin_id("unregistered");
        assert_eq!(registry.effect(unknown), None);
        assert_eq!(registry.replay_policy(unknown), None);
        assert_eq!(manifest.effect(unknown), None);
        assert_eq!(manifest.replay_policy(unknown), None);
        assert_eq!(
            registry.set_replay_policy(unknown, NativeReplayPolicy::Skip),
            Err(RegistrationError::UnknownBuiltin(unknown)),
        );
        assert_eq!(registry.manifest(), manifest);
        let bare = BuiltinManifest::new([("query", query)]);
        assert_eq!(bare.effect(query), None);
        assert_eq!(bare.replay_policy(query), None);
        let declared = bare
            .clone()
            .with_effects(BTreeMap::from([(query, NativeEffect::Query)]));
        assert_ne!(bare.hash(), declared.hash());
        assert_eq!(
            declared.replay_policy(query),
            Some(NativeReplayPolicy::RecordResult)
        );
        let changed = bare.with_effects(BTreeMap::from([(query, NativeEffect::Pure)]));
        assert_ne!(declared.hash(), changed.hash());
        assert_ne!(
            changed.hash(),
            changed
                .clone()
                .with_replay_policies(BTreeMap::from([(query, NativeReplayPolicy::Execute),]))
                .hash(),
            "explicit overrides participate even when matching the default",
        );
        macro_rules! typed_builder_api {
            ($builder_name:literal, $builder_tag:literal, $operation_name:literal, $operation_tag:literal, $hook_name:literal) => {
                mod forwarded_builder {
                    #[derive(Clone, Copy, crate::HksHandle)]
                    #[hks(name = $builder_name, handle_type = ($builder_tag))]
                    pub(super) struct Builder(pub(super) u64);
                    #[derive(Clone, Copy, crate::HksHandle)]
                    #[hks(name = ($operation_name), handle_type = $operation_tag)]
                    pub(super) struct Operation(pub(super) u64);
                    pub(super) fn register(
                        registry: &mut crate::native::NativeRegistry<usize>,
                    ) -> Result<(), crate::native::RegistrationError> {
                        api::register_hks(registry)
                    }

                    #[crate::hks_module(effect = effect)]
                    pub(super) mod api {
                        use super::{Builder, Operation};
                        use crate::native::NativeError;

                        #[hks(name = $hook_name, selector = ($builder_name), receiver)]
                        fn tune(
                            _: &mut usize,
                            builder: Builder,
                            amount: u64,
                        ) -> Result<Builder, NativeError> {
                            Ok(Builder(builder.0 + amount))
                        }

                        #[hks(name = "commit", receiver, statement_commit)]
                        fn commit(
                            context: &mut usize,
                            builder: Builder,
                        ) -> Result<Operation, NativeError> {
                            *context += 1;
                            Ok(Operation(builder.0))
                        }
                    }
                }
            };
        }
        typed_builder_api!("ForwardedBuilder", 901, "ForwardedOperation", 902, "tune");
        let mut builders = NativeRegistry::<usize>::new();
        forwarded_builder::register(&mut builders).expect("forwarded metadata");
        let builder_type = forwarded_builder::Builder::hks_script_type(&mut builders);
        let operation_type = forwarded_builder::Operation::hks_script_type(&mut builders);
        let manifest = builders.manifest();
        let tune = manifest
            .resolve_selector("ForwardedBuilder", "tune")
            .expect("typed hook");
        let commit = manifest.resolve("commit").expect("commit");
        assert_eq!(
            builders.signature(tune),
            Some(&FunctionSignature {
                receiver: Some(builder_type.clone()),
                parameters: vec![T::UInt],
                variadic: None,
                result: builder_type.clone(),
                auto_bounds: Vec::new(),
            })
        );
        assert_eq!(
            builders.signature(commit),
            Some(&FunctionSignature {
                receiver: Some(builder_type),
                parameters: vec![],
                variadic: None,
                result: operation_type,
                auto_bounds: Vec::new(),
            })
        );
        assert!(manifest.statement_commits().contains(&commit));
        let mut commits = 0;
        let tuned = builders
            .call(
                &mut commits,
                &BuiltinCall {
                    builtin: tune,
                    receiver: Some(Value::Handle {
                        type_id: 901,
                        id: 7,
                    }),
                    arguments: vec![crate::CallArgument {
                        label: None,
                        value: Value::UInt(5),
                    }],
                },
            )
            .expect("typed builder receiver");
        assert_eq!(
            tuned,
            Value::Handle {
                type_id: 901,
                id: 12
            }
        );
        assert_eq!(
            builders
                .call(
                    &mut commits,
                    &BuiltinCall {
                        builtin: commit,
                        receiver: Some(tuned),
                        arguments: vec![],
                    }
                )
                .expect("receiver statement commit"),
            Value::Handle {
                type_id: 902,
                id: 12
            }
        );
        assert_eq!(commits, 1);

        #[crate::hks_module("operators", effect = query)]
        mod operators {
            use super::NativeError;

            #[hks(operator = ":", effect = pure)]
            fn native_join(_: &mut (), left: String, right: String) -> Result<String, NativeError> {
                Ok(format!("{left}{right}"))
            }

            #[hks(raw)]
            fn sample(_: &mut (), _: &crate::BuiltinCall) -> Result<crate::Value, NativeError> {
                Ok(crate::Value::Unit)
            }

            #[hks(raw, operator = "+", effect = effect, replay = skip)]
            fn durable(_: &mut (), _: &crate::BuiltinCall) -> Result<crate::Value, NativeError> {
                Ok(crate::Value::Unit)
            }

            #[hks(effect = effect)]
            fn rebuild(_: &mut ()) -> Result<(), NativeError> {
                Ok(())
            }
        }
        let mut registry = NativeRegistry::<()>::new();
        operators::register_hks(&mut registry).expect("typed module operator");
        let manifest = registry.manifest();
        let builtin = manifest
            .resolve_operator(":")
            .expect("operator attribute honored");
        assert_eq!(manifest.effect(builtin), Some(NativeEffect::Pure));
        assert_eq!(
            manifest.replay_policy(builtin),
            Some(NativeReplayPolicy::Execute)
        );
        let query = manifest
            .resolve_selector("operators", "sample")
            .expect("raw query");
        assert_eq!(manifest.effect(query), Some(NativeEffect::Query));
        assert_eq!(
            manifest.replay_policy(query),
            Some(NativeReplayPolicy::RecordResult)
        );
        let durable = manifest.resolve_operator("+").expect("raw operator");
        assert_eq!(manifest.effect(durable), Some(NativeEffect::Effect));
        assert_eq!(
            manifest.replay_policy(durable),
            Some(NativeReplayPolicy::Skip)
        );
        let rebuild = manifest
            .resolve_selector("operators", "rebuild")
            .expect("effect");
        assert_eq!(manifest.effect(rebuild), Some(NativeEffect::Effect));
        assert_eq!(
            manifest.replay_policy(rebuild),
            Some(NativeReplayPolicy::Execute)
        );
        assert!(manifest.resolve_selector("operators", "join").is_none());
        assert!(manifest.resolve("join").is_none());
        assert_eq!(
            manifest.signature(builtin),
            Some(&FunctionSignature {
                receiver: None,
                parameters: vec![T::String, T::String],
                variadic: None,
                result: T::String,
                auto_bounds: Vec::new(),
            })
        );
        assert_eq!(
            registry
                .call(
                    &mut (),
                    &BuiltinCall {
                        builtin,
                        receiver: None,
                        arguments: ["a", "b"]
                            .into_iter()
                            .map(|value| crate::CallArgument {
                                label: None,
                                value: Value::String(value.into()),
                            })
                            .collect(),
                    },
                )
                .expect("typed operator dispatch"),
            Value::String("ab".into())
        );
    }

    #[test]
    fn raw_dispatch_seals_nested_enum_identity_without_changing_erased_values() {
        use crate::ScriptType as T;
        let mut registry = NativeRegistry::<usize>::new();
        let native = registry.define_type("NativeChoice");
        let foreign = registry.define_type("ForeignChoice");
        let schema = T::Enum {
            name: native,
            arguments: vec![],
            variants: [("ready".into(), vec![])].into(),
        };
        let builtin = registry
            .register_raw_fn("submitChoice", NativeEffect::Effect, |count, _| {
                *count += 1;
                Ok(Value::Unit)
            })
            .unwrap();
        let nested = T::List(Box::new(T::Optional(Box::new(T::Union(vec![
            schema.clone(),
            T::String,
        ])))));
        registry
            .set_signature(
                builtin,
                FunctionSignature {
                    receiver: Some(schema.clone()),
                    parameters: vec![nested],
                    variadic: Some(schema.clone()),
                    result: T::Unit,
                    auto_bounds: Vec::new(),
                },
            )
            .unwrap();
        let choice = |type_id| Value::Typed {
            type_id,
            value: Box::new(Value::Tuple(vec![Value::Symbol("ready".into())])),
        };
        let argument = |value| crate::CallArgument { label: None, value };
        let make_call = |receiver, nested, variadic| BuiltinCall {
            builtin,
            receiver: Some(receiver),
            arguments: vec![argument(nested), argument(variadic)],
        };
        let valid = Value::List(vec![
            Value::Optional(Some(Box::new(choice(native)))),
            Value::String("custom".into()),
        ]);
        let mut count = 0;
        assert!(
            registry
                .call(
                    &mut count,
                    &make_call(choice(native), valid.clone(), choice(native))
                )
                .is_ok()
        );
        for call in [
            make_call(choice(foreign), valid.clone(), choice(native)),
            make_call(
                choice(native),
                Value::List(vec![Value::Optional(Some(Box::new(choice(foreign))))]),
                choice(native),
            ),
            make_call(choice(native), valid.clone(), choice(foreign)),
        ] {
            assert!(registry.call(&mut count, &call).is_err());
        }
        assert_eq!(
            count, 1,
            "rejected identities must never invoke the raw capability"
        );
        registry
            .set_signature(
                builtin,
                FunctionSignature {
                    receiver: None,
                    parameters: vec![T::Any],
                    variadic: None,
                    result: T::Unit,
                    auto_bounds: Vec::new(),
                },
            )
            .unwrap();
        let call = BuiltinCall {
            builtin,
            receiver: None,
            arguments: vec![argument(choice(foreign))],
        };
        assert!(
            registry.call(&mut count, &call).is_ok(),
            "replacing a signature must replace cached checks"
        );
        assert_eq!(count, 2);
    }
}
