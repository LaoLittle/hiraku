use super::{
    discovery::AuthoringIndex,
    signatures::{
        fallback_manifest_signature, native_type, presentation_from_schema,
        signature_from_overloads, subtype_to_asset_hint,
    },
    types::*,
};
use hiraku_engine::authoring::{
    EnumSchema, EnumVariantSchema, FluentCardinality, FluentParamKind, FluentPropertyMeta,
    ScriptApi, ScriptDomain, script_api, universal_schema_bundle,
};
use hiraku_schema::{
    CallableKey, CallableRole, EnumSchemaRef, FluentCardinality as SchemaCardinality,
    FluentModifierSchema, InvocationSchema, PluginSchemaBundle, PropertySchema,
    ScriptDomain as SchemaDomain, StructSchema, StructSchemaRef, ValueDomain,
};
use hiraku_script::{BuiltinId, BuiltinManifest, ast::Stmt};
use std::{
    collections::{BTreeMap, HashSet},
    sync::{LazyLock, Mutex, OnceLock},
};

pub fn engine_catalog() -> &'static EngineCatalog {
    static CATALOG: LazyLock<EngineCatalog> = LazyLock::new(EngineCatalog::build);
    &CATALOG
}

fn intern_catalog_str(value: &str) -> &'static str {
    static INTERNER: OnceLock<Mutex<HashSet<&'static str>>> = OnceLock::new();
    if value.is_empty() {
        return "";
    }
    let set = INTERNER.get_or_init(|| Mutex::new(HashSet::new()));
    if let Ok(mut guard) = set.lock() {
        if let Some(&existing) = guard.get(value) {
            return existing;
        }
        let leaked: &'static str = Box::leak(value.to_owned().into_boxed_str());
        guard.insert(leaked);
        leaked
    } else {
        ""
    }
}

pub struct EngineCatalog {
    story_bundle: PluginSchemaBundle,
    ui_bundle: PluginSchemaBundle,
    operations: Vec<OperationSpec>,
    by_domain: [BTreeMap<String, OperationId>; 2],
    constructors: Vec<ConstructorSpec>,
    builders: Vec<BuilderSpec>,
    methods: Vec<(BuilderId, usize)>,
    enums: Vec<EnumSchema>,
    types: Vec<TypeRef>,
}

fn visible(
    domain: ScriptDomain,
    manifest: &BuiltinManifest,
    name: &str,
    id: Option<BuiltinId>,
) -> bool {
    !name
        .split('.')
        .any(|part| part == "intrinsics" || part.starts_with("__"))
        && !matches!(name, "profile.read_raw" | "profile.write_any")
        && !name.starts_with("operator ")
        && manifest.removed_function(name).is_none()
        && !name
            .rsplit_once('.')
            .is_some_and(|(owner, method)| manifest.removed_selector(owner, method).is_some())
        && id
            .and_then(|id| manifest.required_capability(id))
            .is_none_or(|cap| domain.allows_capability(cap))
}

fn domain_index(domain: ScriptDomain) -> usize {
    usize::from(domain == ScriptDomain::Ui)
}

impl EngineCatalog {
    fn build() -> Self {
        let story_api = script_api(false);
        let ui_api = script_api(true);
        let mut story_bundle = universal_schema_bundle(SchemaDomain::Story);
        let mut ui_bundle = universal_schema_bundle(SchemaDomain::Ui);
        filter_bundle_visibility(ScriptDomain::Story, &story_api.manifest, &mut story_bundle);
        filter_bundle_visibility(ScriptDomain::Ui, &ui_api.manifest, &mut ui_bundle);

        let mut catalog = Self {
            story_bundle,
            ui_bundle,
            operations: Vec::new(),
            by_domain: [BTreeMap::new(), BTreeMap::new()],
            constructors: Vec::new(),
            builders: Vec::new(),
            methods: Vec::new(),
            enums: Vec::new(),
            types: Vec::new(),
        };

        // 1. Build Story fluent `BuilderSpec`s and `MethodSpec`s directly from `story_bundle`.
        let mut grouped_methods: BTreeMap<String, Vec<&InvocationSchema>> = BTreeMap::new();
        for inv in &catalog.story_bundle.invocations {
            if let Some(rx) = inv.callable.receiver_type.as_deref() {
                grouped_methods.entry(rx.to_owned()).or_default().push(inv);
            }
        }
        let mut built_builders = Vec::with_capacity(grouped_methods.len());
        for (builder_type, method_invs) in grouped_methods {
            let id = BuilderId(built_builders.len());
            let mut methods = Vec::with_capacity(method_invs.len());
            for inv in method_invs {
                let mod_meta =
                    find_fluent_modifier_meta(&catalog.story_bundle, &builder_type, inv);
                let qualified = format!("{builder_type}.{}", inv.callable.public_name);
                let (mut signature, _) = signature_from_overloads(
                    &qualified,
                    inv.role,
                    &inv.overloads,
                    Vec::new(),
                    None,
                    mod_meta
                        .as_ref()
                        .map(|m| TypeRef(m.return_type.clone())),
                    Some(&catalog.story_bundle),
                );
                let method_idx = catalog.methods.len();
                signature.id = SignatureId(method_idx);
                let method_id = MethodId(method_idx);
                catalog.methods.push((id, methods.len()));

                let (property, is_terminal, is_statement_commit) = match mod_meta {
                    Some(m) => {
                        let cardinality = match &m.cardinality {
                            SchemaCardinality::Singleton => FluentCardinality::Singleton,
                            SchemaCardinality::OrderedList => FluentCardinality::OrderedList,
                            SchemaCardinality::ExclusiveGroup(g) => {
                                FluentCardinality::ExclusiveGroup(intern_catalog_str(g))
                            }
                            SchemaCardinality::Sequential => FluentCardinality::Sequential,
                        };
                        (
                            FluentPropertyMeta {
                                label: intern_catalog_str(&m.label),
                                group: intern_catalog_str(
                                    m.group.as_deref().unwrap_or("Properties"),
                                ),
                                pinned: m.pinned,
                                cardinality,
                                order: u16::try_from(m.order.max(0)).unwrap_or(500),
                            },
                            m.is_terminal,
                            m.is_statement_commit,
                        )
                    }
                    None => {
                        let ret = signature.return_type.as_str();
                        let is_term = ret != builder_type && !ret.ends_with("Builder");
                        (
                            FluentPropertyMeta {
                                label: intern_catalog_str(&inv.display_name),
                                group: if is_term { "Actions" } else { "Properties" },
                                pinned: false,
                                cardinality: if is_term {
                                    FluentCardinality::Sequential
                                } else {
                                    FluentCardinality::Singleton
                                },
                                order: 500,
                            },
                            is_term,
                            inv.is_statement_commit,
                        )
                    }
                };

                methods.push(MethodSpec {
                    id: method_id,
                    name: inv.callable.public_name.clone(),
                    signature,
                    property,
                    is_terminal,
                    is_statement_commit,
                });
            }
            built_builders.push(BuilderSpec {
                id,
                type_name: builder_type,
                methods,
            });
        }
        catalog.builders = built_builders;

        // 2. Build Story and UI domain `OperationSpec`s & `ConstructorSpec`s from `universal_schema_bundle`.
        catalog.add_domain(ScriptDomain::Story, story_api);
        catalog.add_domain(ScriptDomain::Ui, ui_api);

        // 3. Project legacy `EnumSchema` views from `story_bundle.enums`.
        let mut enums_map = BTreeMap::new();
        for en in catalog.story_bundle.enums.values() {
            let variants = en
                .variants
                .iter()
                .map(|v| EnumVariantSchema {
                    name: v.name.clone(),
                    params: v
                        .payload
                        .iter()
                        .map(|p| project_property_to_legacy_fluent_kind(p, &catalog.story_bundle))
                        .collect(),
                })
                .collect();
            enums_map.insert(
                en.public_name.clone(),
                EnumSchema {
                    name: en.public_name.clone(),
                    variants,
                },
            );
        }
        catalog.enums = enums_map.into_values().collect();

        // 4. Populate deduplicated type table.
        for id in 0..catalog.methods.len() + catalog.operations.len() {
            let signature = catalog.signature(SignatureId(id)).unwrap();
            let types = signature
                .params
                .iter()
                .map(|p| p.ty.clone())
                .chain(signature.variadic.clone())
                .chain([signature.return_type.clone()])
                .collect::<Vec<_>>();
            catalog.types.extend(types);
        }
        catalog
            .types
            .extend(catalog.enums.iter().map(|e| TypeRef(e.name.clone())));
        catalog.types.extend(
            catalog
                .builders
                .iter()
                .map(|b| TypeRef(b.type_name.clone())),
        );
        catalog.types.sort();
        catalog.types.dedup();
        catalog
    }

    fn add_domain(&mut self, domain: ScriptDomain, api: ScriptApi) {
        let manifest = &api.manifest;
        let (type_params_by_callee, variadic_by_callee, exact_return_by_callee) =
            collect_domain_generic_and_return_info(&api);

        let bundle_clone = match domain {
            ScriptDomain::Story => self.story_bundle.clone(),
            ScriptDomain::Ui => self.ui_bundle.clone(),
        };

        let mut entries: BTreeMap<String, (SignatureSpec, bool, Option<InvocationSchema>)> =
            BTreeMap::new();

        // Authoritative entries from `universal_schema_bundle(domain)`.
        for inv in &bundle_clone.invocations {
            if inv.callable.receiver_type.is_some() {
                continue;
            }
            let callee = inv.callable.qualified_name();
            if !visible(
                domain,
                manifest,
                &callee,
                manifest.resolve_callable(&callee),
            ) {
                continue;
            }
            let type_params = type_params_by_callee
                .get(&callee)
                .cloned()
                .unwrap_or_default();
            let variadic = variadic_by_callee.get(&callee).cloned();
            let ret_override = exact_return_by_callee.get(&callee).cloned();
            let (sig, requires_trailing_block) = signature_from_overloads(
                &callee,
                inv.role,
                &inv.overloads,
                type_params,
                variadic,
                ret_override,
                Some(&bundle_clone),
            );
            entries.insert(callee, (sig, requires_trailing_block, Some(inv.clone())));
        }

        // Fallback for any visible static-member callable candidate not modeled in `invocations`.
        for (name, id) in manifest.callable_name_candidates() {
            if entries.contains_key(&name) || !visible(domain, manifest, &name, Some(id)) {
                continue;
            }
            if let Some(sig) = fallback_manifest_signature(manifest, id, &name) {
                entries.insert(name, (sig, false, None));
            }
        }

        for (callee, (mut signature, requires_trailing_block, inv_opt)) in entries {
            let id = OperationId(self.operations.len());
            signature.id = SignatureId(self.methods.len() + id.0);
            let ret_name = signature.return_type.as_str();
            let is_story_ctor = domain == ScriptDomain::Story
                && ret_name != "Unit"
                && ret_name != "Never"
                && self.builder_by_name(ret_name).is_some()
                && !bundle_clone
                    .enums
                    .contains_key(&EnumSchemaRef::from(ret_name));
            let constructor = is_story_ctor.then(|| {
                let cid = ConstructorId(self.constructors.len());
                self.constructors.push(ConstructorSpec {
                    id: cid,
                    callee: callee.clone(),
                    builder_type: ret_name.to_owned(),
                    operation: id,
                    signature: signature.id,
                });
                cid
            });

            // Astra §9.2: `requires_trailing_block` is driven purely by `CallableRole::TrailingBody`
            // on `InvocationSchema` (zero hardcoded `"story.withInput"` callee string checks!).
            let mut execution = self.contract_for_type(domain, &signature.return_type);
            execution.requires_trailing_block = requires_trailing_block;
            self.by_domain[domain_index(domain)].insert(callee.clone(), id);
            self.operations.push(OperationSpec {
                id,
                domain,
                presentation: presentation_from_schema(&callee, inv_opt.as_ref()),
                callee,
                signature,
                execution,
                constructor,
            });
        }
    }

    pub fn schema_bundle(&self, domain: ScriptDomain) -> &PluginSchemaBundle {
        match domain {
            ScriptDomain::Story => &self.story_bundle,
            ScriptDomain::Ui => &self.ui_bundle,
        }
    }

    pub fn invocation_schema(
        &self,
        domain: ScriptDomain,
        callee: &str,
    ) -> Option<&InvocationSchema> {
        let schema_domain: SchemaDomain = domain.into();
        let key = if let Some((ns, member)) = callee.split_once('.') {
            CallableKey::namespaced(schema_domain, ns, member)
        } else {
            CallableKey::global(schema_domain, callee)
        };
        self.schema_bundle(domain).invocation(&key)
    }

    pub fn method_invocation_schema(
        &self,
        domain: ScriptDomain,
        receiver_type: &str,
        method_name: &str,
    ) -> Option<&InvocationSchema> {
        let key = CallableKey::method(domain.into(), receiver_type, method_name);
        self.schema_bundle(domain).invocation(&key)
    }

    pub fn struct_schema(&self, domain: ScriptDomain, id: &str) -> Option<&StructSchema> {
        self.schema_bundle(domain)
            .struct_schema(&StructSchemaRef::from(id))
    }

    pub fn universal_enum_schema(
        &self,
        domain: ScriptDomain,
        id: &str,
    ) -> Option<&hiraku_schema::EnumSchema> {
        self.schema_bundle(domain)
            .enum_schema(&EnumSchemaRef::from(id))
    }

    pub fn operations_for_domain(
        &self,
        domain: ScriptDomain,
    ) -> impl Iterator<Item = &OperationSpec> {
        self.operations.iter().filter(move |op| op.domain == domain)
    }
    pub fn operation_by_callee(
        &self,
        domain: ScriptDomain,
        callee: &str,
    ) -> Option<&OperationSpec> {
        self.operation(*self.by_domain[domain_index(domain)].get(callee)?)
    }
    pub fn operation(&self, id: OperationId) -> Option<&OperationSpec> {
        self.operations.get(id.0)
    }
    pub fn constructor(&self, id: ConstructorId) -> Option<&ConstructorSpec> {
        self.constructors.get(id.0)
    }
    pub fn constructor_by_callee(&self, callee: &str) -> Option<&ConstructorSpec> {
        self.constructor(
            self.operation_by_callee(ScriptDomain::Story, callee)?
                .constructor?,
        )
    }
    pub fn builder(&self, id: BuilderId) -> Option<&BuilderSpec> {
        self.builders.get(id.0)
    }
    pub fn builder_by_name(&self, name: &str) -> Option<&BuilderSpec> {
        self.builders.iter().find(|b| b.type_name == name)
    }
    pub fn method(&self, id: MethodId) -> Option<&MethodSpec> {
        let &(builder, index) = self.methods.get(id.0)?;
        self.builder(builder)?.methods.get(index)
    }
    pub fn method_by_name(&self, builder_type: &str, method_name: &str) -> Option<&MethodSpec> {
        self.builder_by_name(builder_type)?
            .methods
            .iter()
            .find(|m| m.name == method_name)
    }
    pub fn signature(&self, id: SignatureId) -> Option<&SignatureSpec> {
        if id.0 < self.methods.len() {
            Some(&self.method(MethodId(id.0))?.signature)
        } else {
            Some(
                &self
                    .operation(OperationId(id.0 - self.methods.len()))?
                    .signature,
            )
        }
    }
    pub fn type_id(&self, name: &str) -> Option<TypeId> {
        self.types
            .binary_search_by(|t| t.as_str().cmp(name))
            .ok()
            .map(TypeId)
    }
    pub fn type_ref(&self, id: TypeId) -> Option<&TypeRef> {
        self.types.get(id.0)
    }
    pub fn enum_by_name(&self, name: &str) -> Option<&EnumSchema> {
        self.enums.iter().find(|e| e.name == name)
    }
    pub fn is_engine_symbol(&self, domain: ScriptDomain, callee: &str) -> bool {
        self.operation_by_callee(domain, callee).is_some()
    }

    pub(super) fn contract_for_type(
        &self,
        domain: ScriptDomain,
        ty: &TypeRef,
    ) -> ExecutionContract {
        let result = match ty.as_str() {
            "()" | "Unit" => ResultContract::Unit,
            "Never" => ResultContract::Never,
            "UiEffect" if domain == ScriptDomain::Ui => ResultContract::UiEffect,
            name if domain == ScriptDomain::Story && self.builder_by_name(name).is_some() => {
                let has = |method| self.method_by_name(name, method).is_some();
                let (has_commit, has_await, has_cancel) =
                    (has("commit"), has("await"), has("cancel"));
                if !has_commit && (has_await || has_cancel) {
                    ResultContract::Operation {
                        operation_type: name.into(),
                        has_await,
                        has_cancel,
                    }
                } else {
                    ResultContract::Builder {
                        builder_type: name.into(),
                        has_commit,
                        has_await,
                        has_cancel,
                    }
                }
            }
            _ => ResultContract::Value(ty.clone()),
        };
        ExecutionContract {
            result,
            requires_trailing_block: false,
        }
    }

    /// Follow Story receiver types, including transitions through commit and await.
    pub fn evaluate_chain_contract(
        &self,
        root_callee: &str,
        modifier_names: &[&str],
    ) -> Option<ExecutionContract> {
        let op = self.operation_by_callee(ScriptDomain::Story, root_callee)?;
        if modifier_names.is_empty() {
            return Some(op.execution.clone());
        }
        self.evaluate_receiver_chain(op.signature.return_type.as_str(), modifier_names)
    }

    /// Follow method transitions starting from an already-bound Story builder or handle type
    /// (e.g. `Actor`, `Stage`, `Countdown`, `MountedUi`).
    pub fn evaluate_receiver_chain(
        &self,
        initial_type: &str,
        modifier_names: &[&str],
    ) -> Option<ExecutionContract> {
        let mut current = initial_type;
        for name in modifier_names {
            current = self
                .method_by_name(current, name)?
                .signature
                .return_type
                .as_str();
        }
        Some(self.contract_for_type(ScriptDomain::Story, &TypeRef(current.to_owned())))
    }
}

/// Versioned snapshot merging the immutable [`EngineCatalog`], harvested project `.hks` schema
/// bundles (`@:range`, `@:asset`, `@:colorSlice`, `@:project`, `///` docs, `= const` defaults),
/// and registered external [`PluginSchemaBundle`]s (Astra §10.2).
#[derive(Clone, Debug)]
pub struct VersionedResolvedCatalog {
    version: u64,
    index_generation: u64,
    project_bundles: Vec<PluginSchemaBundle>,
    plugin_bundles: Vec<PluginSchemaBundle>,
}

impl Default for VersionedResolvedCatalog {
    fn default() -> Self {
        Self {
            version: 1,
            index_generation: 0,
            project_bundles: Vec::new(),
            plugin_bundles: Vec::new(),
        }
    }
}

impl VersionedResolvedCatalog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn index_generation(&self) -> u64 {
        self.index_generation
    }

    pub fn engine(&self) -> &'static EngineCatalog {
        engine_catalog()
    }

    pub fn project_bundles(&self) -> &[PluginSchemaBundle] {
        &self.project_bundles
    }

    pub fn plugin_bundles(&self) -> &[PluginSchemaBundle] {
        &self.plugin_bundles
    }

    pub fn set_plugin_bundles(&mut self, bundles: Vec<PluginSchemaBundle>) {
        if self.plugin_bundles != bundles {
            self.plugin_bundles = bundles;
            self.version = self.version.wrapping_add(1).max(1);
        }
    }

    pub(super) fn rebuild_from_documents(
        &mut self,
        index_generation: u64,
        project_bundles: Vec<PluginSchemaBundle>,
    ) {
        self.index_generation = index_generation;
        self.project_bundles = project_bundles;
        self.version = self.version.wrapping_add(1).max(1);
    }

    /// Resolves an invocation schema (adapted to the exact call-site `CallableKey` spelling so
    /// `TargetId::HksInvocation` & `HksSourceBackend` bind bare, aliased, and `@`-qualified calls
    /// seamlessly) across project functions, engine builtins, and external plugin bundles.
    pub fn resolve_invocation(
        &self,
        domain: ScriptDomain,
        active_script: &str,
        callee: &str,
        index: Option<&AuthoringIndex>,
    ) -> Option<InvocationSchema> {
        let schema_domain: SchemaDomain = domain.into();
        let prefer_project = !callee.contains('.') || callee.starts_with('@');

        if prefer_project
            && let Some(idx) = index
            && let Some(fn_sig) = idx
                .functions
                .resolve_project_call(active_script, callee)
                .or_else(|| idx.functions.resolve_global_export(callee))
        {
            return Some(self.adapt_invocation_for_call_site(
                schema_domain,
                callee,
                &fn_sig.schema,
            ));
        }

        if let Some(engine_inv) = engine_catalog().invocation_schema(domain, callee) {
            return Some(self.attach_project_extension_modifiers(domain, engine_inv.clone()));
        }

        if let Some(idx) = index
            && let Some(fn_sig) = idx
                .functions
                .resolve_project_call(active_script, callee)
                .or_else(|| idx.functions.resolve_global_export(callee))
        {
            return Some(self.adapt_invocation_for_call_site(
                schema_domain,
                callee,
                &fn_sig.schema,
            ));
        }

        // Check external plugin bundles.
        let key = call_site_callable_key(schema_domain, callee);
        for bundle in &self.plugin_bundles {
            if let Some(inv) = bundle.invocation(&key) {
                return Some(inv.clone());
            }
        }
        for bundle in &self.project_bundles {
            if let Some(inv) = bundle.invocation(&key) {
                return Some(inv.clone());
            }
        }
        None
    }

    /// Zero-allocation reference lookup for call-site validation (such as `SchemaAssetWalker` in
    /// `EditorProject::run_diagnostics`) where fluent modifier synthesis is unnecessary.
    pub fn resolve_invocation_ref<'a>(
        &'a self,
        domain: ScriptDomain,
        active_script: &str,
        callee: &str,
        index: Option<&'a AuthoringIndex>,
    ) -> Option<&'a InvocationSchema> {
        let schema_domain: SchemaDomain = domain.into();
        let prefer_project = !callee.contains('.') || callee.starts_with('@');

        if prefer_project
            && let Some(idx) = index
            && let Some(fn_sig) = idx
                .functions
                .resolve_project_call(active_script, callee)
                .or_else(|| idx.functions.resolve_global_export(callee))
        {
            return Some(&fn_sig.schema);
        }

        if let Some(engine_inv) = engine_catalog().invocation_schema(domain, callee) {
            return Some(engine_inv);
        }

        if let Some(idx) = index
            && let Some(fn_sig) = idx
                .functions
                .resolve_project_call(active_script, callee)
                .or_else(|| idx.functions.resolve_global_export(callee))
        {
            return Some(&fn_sig.schema);
        }

        let key = call_site_callable_key(schema_domain, callee);
        for bundle in &self.plugin_bundles {
            if let Some(inv) = bundle.invocation(&key) {
                return Some(inv);
            }
        }
        for bundle in &self.project_bundles {
            if let Some(inv) = bundle.invocation(&key) {
                return Some(inv);
            }
        }
        None
    }

    /// Resolves a method `InvocationSchema` on `receiver_type` (checking user `extend Type`
    /// methods, external plugins, and built-in engine builders).
    pub fn resolve_method_invocation(
        &self,
        domain: ScriptDomain,
        receiver_type: &str,
        method_name: &str,
    ) -> Option<&InvocationSchema> {
        let key = CallableKey::method(domain.into(), receiver_type, method_name);
        for bundle in self.project_bundles.iter().chain(&self.plugin_bundles) {
            if let Some(inv) = bundle.invocation(&key) {
                return Some(inv);
            }
        }
        if let Some(inv) = engine_catalog().method_invocation_schema(domain, receiver_type, method_name)
        {
            return Some(inv);
        }
        // `Actor` handle chains can invoke `ActorBuilder` methods via implicit promotion.
        if receiver_type == "Actor" {
            return engine_catalog().method_invocation_schema(domain, "ActorBuilder", method_name);
        }
        if receiver_type == "SfxBuilder" {
            return engine_catalog()
                .method_invocation_schema(domain, "NamedSfxBuilder", method_name);
        }
        None
    }

    /// Builds an [`InvocationSchema`] representing a tracked-handle call chain such as
    /// `st.setLightColor("sun", 1.0, 0.5, 0.25)` or `hero.pose("smile").tint(255, 128, 64, a)` so
    /// `PropertySession` and `HksSourceBackend` inspect and patch handle chains identically to
    /// constructor chains.
    pub fn resolve_handle_chain_invocation(
        &self,
        domain: ScriptDomain,
        handle_var: &str,
        receiver_type: &str,
        first_method: &str,
    ) -> Option<InvocationSchema> {
        let base_method = self
            .resolve_method_invocation(domain, receiver_type, first_method)?
            .clone();
        let ret_type = base_method
            .overloads
            .first()
            .map(|ov| ov.return_type.clone())
            .unwrap_or_else(|| "Unit".into());
        let mut out = base_method;
        out.callable = CallableKey::namespaced(domain.into(), handle_var, first_method);
        out.fluent_modifiers = self.collect_reachable_fluent_modifiers(domain, &ret_type);
        out.is_awaitable = self
            .engine()
            .evaluate_receiver_chain(receiver_type, &[first_method])
            .is_some_and(|c| c.allows_await());
        Some(out)
    }

    pub fn resolve_struct(&self, id: &StructSchemaRef) -> Option<&StructSchema> {
        self.project_bundles
            .iter()
            .chain(&self.plugin_bundles)
            .find_map(|b| b.struct_schema(id))
            .or_else(|| engine_catalog().story_bundle.struct_schema(id))
            .or_else(|| engine_catalog().ui_bundle.struct_schema(id))
    }

    pub fn resolve_enum(&self, id: &EnumSchemaRef) -> Option<&hiraku_schema::EnumSchema> {
        self.project_bundles
            .iter()
            .chain(&self.plugin_bundles)
            .find_map(|b| b.enum_schema(id))
            .or_else(|| engine_catalog().story_bundle.enum_schema(id))
            .or_else(|| engine_catalog().ui_bundle.enum_schema(id))
    }

    /// Assembles the ordered [`PluginSchemaBundle`] stack for a [`crate::model::universal_inspector::PropertySession`]
    /// inspecting `active_script` in `domain` (including call-site alias & local `fn` projections
    /// so `PropertySession::resolve_invocation_schema` and `HksSourceBackend` resolve every project
    /// and built-in callable, struct, and enum).
    pub fn schema_bundles_for_session(
        &self,
        domain: ScriptDomain,
        active_script: Option<&str>,
        index: Option<&AuthoringIndex>,
    ) -> Vec<PluginSchemaBundle> {
        let schema_domain: SchemaDomain = domain.into();
        let mut bundles = Vec::with_capacity(self.project_bundles.len() + self.plugin_bundles.len() + 4);

        if let (Some(script_path), Some(idx)) = (active_script, index) {
            let mut active_scope_bundle =
                PluginSchemaBundle::new("hiraku.project.active_scope", env!("CARGO_PKG_VERSION"));
            let mut seen_keys = HashSet::<CallableKey>::new();

            // 1. Local & bare-callable functions visible in `script_path`.
            for fn_sig in idx.functions.callable_functions_for(script_path) {
                if fn_sig.path == script_path || (fn_sig.exported && !fn_sig.is_ui_component) {
                    let bare_inv =
                        self.adapt_invocation_for_call_site(schema_domain, &fn_sig.name, &fn_sig.schema);
                    if seen_keys.insert(bare_inv.callable.clone()) {
                        active_scope_bundle.invocations.push(bare_inv);
                    }
                }
                if fn_sig.exported {
                    let root_sel = format!("@root.{}.{}", fn_sig.module_path, fn_sig.name);
                    let root_inv = self.adapt_invocation_for_call_site(
                        schema_domain,
                        &root_sel,
                        &fn_sig.schema,
                    );
                    if seen_keys.insert(root_inv.callable.clone()) {
                        active_scope_bundle.invocations.push(root_inv);
                    }
                    let short_mod = fn_sig
                        .module_path
                        .rsplit('.')
                        .next()
                        .unwrap_or(&fn_sig.module_path);
                    let short_sel = format!("@{short_mod}.{}", fn_sig.name);
                    let short_inv = self.adapt_invocation_for_call_site(
                        schema_domain,
                        &short_sel,
                        &fn_sig.schema,
                    );
                    if seen_keys.insert(short_inv.callable.clone()) {
                        active_scope_bundle.invocations.push(short_inv);
                    }
                }
            }

            // 2. Module aliases (`let fx = @root.scripts.fx` -> `fx.play(...)`) and destructured imports.
            if let Some(imports) = idx.functions.imports_for(script_path) {
                for (alias_or_fn, target) in imports {
                    if let Some(fn_sig) = idx.functions.resolve_global_export(target) {
                        // Destructured import `let .{ play } = @fx`
                        let inv = self.adapt_invocation_for_call_site(
                            schema_domain,
                            alias_or_fn,
                            &fn_sig.schema,
                        );
                        if seen_keys.insert(inv.callable.clone()) {
                            active_scope_bundle.invocations.push(inv);
                        }
                    } else {
                        // Module alias `let fx = @root.scripts.fx`
                        let prefix = format!("{target}.");
                        for fn_sig in &idx.functions.declarations {
                            if fn_sig.exported {
                                let qual = format!("{}.{}", fn_sig.module_path, fn_sig.name);
                                if qual.starts_with(&prefix) && fn_sig.module_path == *target {
                                    let aliased_callee = format!("{alias_or_fn}.{}", fn_sig.name);
                                    let inv = self.adapt_invocation_for_call_site(
                                        schema_domain,
                                        &aliased_callee,
                                        &fn_sig.schema,
                                    );
                                    if seen_keys.insert(inv.callable.clone()) {
                                        active_scope_bundle.invocations.push(inv);
                                    }
                                }
                            }
                        }
                    }
                }
            }

            if !active_scope_bundle.invocations.is_empty() {
                bundles.push(active_scope_bundle);
            }
        }

        bundles.extend(self.project_bundles.iter().cloned());
        bundles.extend(self.plugin_bundles.iter().cloned());
        bundles.push(engine_catalog().schema_bundle(domain).clone());
        let other_domain = if domain == ScriptDomain::Story {
            ScriptDomain::Ui
        } else {
            ScriptDomain::Story
        };
        bundles.push(engine_catalog().schema_bundle(other_domain).clone());
        bundles.push(universal_schema_bundle(SchemaDomain::Data));
        bundles
    }

    fn adapt_invocation_for_call_site(
        &self,
        schema_domain: SchemaDomain,
        callee: &str,
        base: &InvocationSchema,
    ) -> InvocationSchema {
        let mut adapted = base.clone();
        adapted.callable = call_site_callable_key(schema_domain, callee);
        if let Ok(script_domain) = ScriptDomain::try_from(schema_domain) {
            adapted = self.attach_project_extension_modifiers(script_domain, adapted);
        }
        adapted
    }

    fn attach_project_extension_modifiers(
        &self,
        domain: ScriptDomain,
        mut inv: InvocationSchema,
    ) -> InvocationSchema {
        if inv.callable.receiver_type.is_none()
            && let Some(ret) = inv.overloads.first().map(|ov| ov.return_type.clone())
            && ret != "Unit"
            && ret != "Never"
        {
            let reachable = self.collect_reachable_fluent_modifiers(domain, &ret);
            for m in reachable {
                if !inv
                    .fluent_modifiers
                    .iter()
                    .any(|existing| existing.method_name == m.method_name)
                {
                    inv.fluent_modifiers.push(m);
                }
            }
        }
        inv
    }

    pub fn collect_reachable_fluent_modifiers(
        &self,
        domain: ScriptDomain,
        root_return_type: &str,
    ) -> Vec<FluentModifierSchema> {
        if matches!(root_return_type, "Unit" | "Never" | "()" | "") {
            return Vec::new();
        }
        let mut chain_types = vec![root_return_type.to_owned()];
        if root_return_type == "Actor" {
            chain_types.push("ActorBuilder".into());
        } else if root_return_type == "SfxBuilder" {
            chain_types.push("NamedSfxBuilder".into());
        } else if root_return_type == "UiSfxBuilder" {
            chain_types.push("UiNamedSfxBuilder".into());
        }

        let mut seen = HashSet::new();
        let mut collected = Vec::new();

        // 1. Copy pre-attached fluent modifiers from any engine constructor returning `root_return_type`.
        for ctor in &engine_catalog().schema_bundle(domain).invocations {
            if ctor.callable.receiver_type.is_none()
                && ctor
                    .overloads
                    .first()
                    .is_some_and(|ov| ov.return_type == root_return_type)
            {
                for m in &ctor.fluent_modifiers {
                    if seen.insert(m.method_name.clone()) {
                        collected.push(m.clone());
                    }
                }
                break;
            }
        }

        // 2. Include receiver methods from project `extend Type`, plugins, and engine bundle.
        for rx in &chain_types {
            for bundle in self
                .project_bundles
                .iter()
                .chain(&self.plugin_bundles)
                .chain(std::iter::once(engine_catalog().schema_bundle(domain)))
            {
                for inv in &bundle.invocations {
                    if inv.callable.receiver_type.as_deref() == Some(rx.as_str())
                        && seen.insert(inv.callable.public_name.clone())
                    {
                        let mod_schema = find_fluent_modifier_meta(bundle, rx, inv)
                            .unwrap_or_else(|| synthesize_modifier_from_invocation(rx, inv));
                        collected.push(mod_schema);
                    }
                }
            }
        }

        collected.sort_by(|a, b| {
            a.order
                .cmp(&b.order)
                .then_with(|| a.method_name.cmp(&b.method_name))
        });
        collected
    }
}

pub fn call_site_callable_key(domain: SchemaDomain, callee: &str) -> CallableKey {
    if let Some((module_part, fn_name)) = callee.rsplit_once('.') {
        CallableKey::namespaced(domain, module_part, fn_name)
    } else {
        CallableKey::global(domain, callee)
    }
}

fn filter_bundle_visibility(
    domain: ScriptDomain,
    manifest: &BuiltinManifest,
    bundle: &mut PluginSchemaBundle,
) {
    bundle.invocations.retain(|inv| {
        if let Some(rx) = inv.callable.receiver_type.as_deref() {
            let qual = format!("{rx}.{}", inv.callable.public_name);
            let builtin = manifest
                .resolve_callable(&qual)
                .or_else(|| manifest.resolve(&inv.callable.public_name));
            visible(domain, manifest, &qual, builtin)
        } else {
            let callee = inv.callable.qualified_name();
            visible(
                domain,
                manifest,
                &callee,
                manifest.resolve_callable(&callee),
            )
        }
    });
}

fn find_fluent_modifier_meta(
    bundle: &PluginSchemaBundle,
    receiver_type: &str,
    method_inv: &InvocationSchema,
) -> Option<FluentModifierSchema> {
    if let Some(self_mod) = method_inv
        .fluent_modifiers
        .iter()
        .find(|m| m.receiver_type == receiver_type && m.method_name == method_inv.callable.public_name)
    {
        return Some(self_mod.clone());
    }
    for ctor in &bundle.invocations {
        if let Some(found) = ctor.fluent_modifiers.iter().find(|m| {
            m.receiver_type == receiver_type && m.method_name == method_inv.callable.public_name
        }) {
            return Some(found.clone());
        }
    }
    None
}

fn synthesize_modifier_from_invocation(
    receiver_type: &str,
    inv: &InvocationSchema,
) -> FluentModifierSchema {
    let return_type = inv
        .overloads
        .first()
        .map_or_else(|| "Unit".into(), |ov| ov.return_type.clone());
    let is_terminal = return_type != receiver_type && !return_type.ends_with("Builder");
    FluentModifierSchema {
        method_name: inv.callable.public_name.clone(),
        receiver_type: receiver_type.to_owned(),
        return_type,
        label: inv.display_name.clone(),
        group: inv.category.clone().or_else(|| {
            Some(if is_terminal {
                "Actions".into()
            } else {
                "Properties".into()
            })
        }),
        doc: inv.doc.clone(),
        pinned: false,
        cardinality: if is_terminal || inv.role == CallableRole::EventHandler {
            SchemaCardinality::Sequential
        } else {
            SchemaCardinality::Singleton
        },
        order: 500,
        is_terminal,
        is_statement_commit: inv.is_statement_commit,
        preview: inv.preview,
        visible_when: None,
        enabled_when: None,
        active_when: None,
        overloads: inv.overloads.clone(),
    }
}

fn collect_domain_generic_and_return_info(
    api: &ScriptApi,
) -> (
    BTreeMap<String, Vec<String>>,
    BTreeMap<String, TypeRef>,
    BTreeMap<String, TypeRef>,
) {
    let mut type_params = BTreeMap::new();
    let mut variadics = BTreeMap::new();
    let mut exact_returns = BTreeMap::new();
    let manifest = &api.manifest;

    for (name, id) in manifest.callable_name_candidates() {
        let Some(sig) = manifest.signature(id) else {
            continue;
        };
        if sig.receiver.is_some() {
            continue;
        }
        let tps: Vec<String> = sig
            .type_parameters()
            .iter()
            .filter_map(|sym| manifest.symbols().resolve(*sym).map(String::from))
            .collect();
        if !tps.is_empty() {
            type_params.entry(name.clone()).or_insert(tps);
        }
        if let Some(var_ty) = &sig.variadic {
            variadics
                .entry(name.clone())
                .or_insert_with(|| TypeRef(native_type(var_ty, manifest)));
        }
        exact_returns
            .entry(name)
            .or_insert_with(|| TypeRef(native_type(&sig.result, manifest)));
    }

    for source in &api.sources {
        let Ok(program) = hiraku_script::parse_program(&source.source) else {
            continue;
        };
        for stmt in program.statements {
            let Stmt::Function {
                exported: true,
                name,
                type_parameters: fn_tps,
                return_type,
                ..
            } = stmt
            else {
                continue;
            };
            let callee = source
                .namespace
                .as_ref()
                .map_or_else(|| name.clone(), |ns| format!("{ns}.{name}"));
            if !fn_tps.is_empty() {
                type_params.insert(callee.clone(), fn_tps);
            }
            let ret = return_type
                .as_ref()
                .map(|ty| TypeRef(ty.span.str_slice(&source.source).trim().to_owned()))
                .unwrap_or_else(|| TypeRef("Unit".into()));
            exact_returns.insert(callee, ret);
        }
    }

    (type_params, variadics, exact_returns)
}

fn project_property_to_legacy_fluent_kind(
    prop: &PropertySchema,
    bundle: &PluginSchemaBundle,
) -> FluentParamKind {
    if matches!(prop.subtype, hiraku_schema::PropertySubType::DurationSec { .. }) {
        return FluentParamKind::Duration;
    }
    let hint = subtype_to_asset_hint(&prop.subtype);
    match &prop.domain {
        ValueDomain::Bool => FluentParamKind::Bool,
        ValueDomain::Int => FluentParamKind::Int,
        ValueDomain::Float => FluentParamKind::Float,
        ValueDomain::String => FluentParamKind::String { asset_hint: hint },
        ValueDomain::Enum(er) => FluentParamKind::Enum {
            enum_names: vec![er.0.clone()],
        },
        ValueDomain::Optional(inner) => project_property_to_legacy_fluent_kind(inner, bundle),
        _ => FluentParamKind::Any,
    }
}
