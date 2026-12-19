use super::{
    signatures::{fluent_params, native_signature, param, presentation, source_type},
    types::*,
};
use hiraku_engine::authoring::{
    EnumSchema, FluentApiSchema, ScriptApi, ScriptDomain, fluent_api_schema, script_api,
};
use hiraku_script::{BuiltinId, BuiltinManifest, ast::Stmt};
use std::{collections::BTreeMap, sync::LazyLock};

pub fn engine_catalog() -> &'static EngineCatalog {
    static CATALOG: LazyLock<EngineCatalog> = LazyLock::new(EngineCatalog::build);
    &CATALOG
}

#[derive(Default)]
pub struct EngineCatalog {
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
        let story = script_api(false);
        let schema = fluent_api_schema();
        let mut catalog = Self::default();
        for builder in &schema.builders {
            let id = BuilderId(catalog.builders.len());
            let mut methods = vec![];
            for method in &builder.methods {
                let name = format!("{}.{}", builder.type_name, method.name);
                let builtin = story
                    .manifest
                    .resolve_callable(&name)
                    .or_else(|| story.manifest.resolve(&method.name));
                if !visible(ScriptDomain::Story, &story.manifest, &name, builtin) {
                    continue;
                }
                let signature = SignatureSpec {
                    id: SignatureId(catalog.methods.len()),
                    type_parameters: vec![],
                    params: fluent_params(&name, &method.params, &[]),
                    variadic: None,
                    return_type: TypeRef(method.return_type.clone()),
                };
                let method_id = MethodId(catalog.methods.len());
                catalog.methods.push((id, methods.len()));
                methods.push(MethodSpec {
                    id: method_id,
                    name: method.name.clone(),
                    signature,
                    property: method.property,
                    is_terminal: method.is_terminal,
                    is_statement_commit: method.is_statement_commit,
                });
            }
            catalog.builders.push(BuilderSpec {
                id,
                type_name: builder.type_name.clone(),
                methods,
            });
        }
        catalog.add_domain(ScriptDomain::Story, story, Some(&schema));
        catalog.add_domain(ScriptDomain::Ui, script_api(true), None);
        catalog.enums = schema.enums;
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

    fn add_domain(
        &mut self,
        domain: ScriptDomain,
        api: ScriptApi,
        schema: Option<&FluentApiSchema>,
    ) {
        let manifest = &api.manifest;
        let mut signatures = BTreeMap::new();
        for (name, id) in manifest.callable_name_candidates() {
            if visible(domain, manifest, &name, Some(id))
                && let Some(sig) = native_signature(manifest, id, &name)
            {
                signatures.entry(name).or_insert(sig);
            }
        }
        for source in api.sources {
            let program =
                hiraku_script::parse_program(&source.source).expect("embedded HKS module");
            for stmt in program.statements {
                let Stmt::Function {
                    exported: true,
                    name,
                    type_parameters,
                    parameters,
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
                if !visible(
                    domain,
                    manifest,
                    &callee,
                    manifest.resolve_callable(&callee),
                ) {
                    continue;
                }
                let params = parameters
                    .iter()
                    .enumerate()
                    .map(|(i, p)| {
                        let ty =
                            p.ty.as_ref()
                                .map(|ty| source_type(&source.source, ty))
                                .unwrap_or_else(|| TypeRef("Any".into()));
                        param(&callee, i, &p.name, ty)
                    })
                    .collect();
                signatures.insert(
                    callee,
                    SignatureSpec {
                        id: SignatureId(0),
                        type_parameters,
                        params,
                        variadic: None,
                        return_type: return_type
                            .as_ref()
                            .map(|ty| source_type(&source.source, ty))
                            .unwrap_or_else(|| TypeRef("Unit".into())),
                    },
                );
            }
        }
        for (callee, mut signature) in signatures {
            let id = OperationId(self.operations.len());
            signature.id = SignatureId(self.methods.len() + id.0);
            let ctor = schema.and_then(|s| s.constructor(&callee));
            if let Some(entry) = ctor.or_else(|| schema.and_then(|s| s.action(&callee))) {
                signature.params = fluent_params(&callee, &entry.params, &signature.params);
            }
            let constructor = ctor.map(|c| {
                let cid = ConstructorId(self.constructors.len());
                self.constructors.push(ConstructorSpec {
                    id: cid,
                    callee: callee.clone(),
                    builder_type: c.builder_type.clone(),
                    operation: id,
                    signature: signature.id,
                });
                cid
            });
            let scoped = matches!(
                callee.as_str(),
                "story.withClickSkip" | "story.withInput" | "ui.withRole"
            );
            if scoped {
                signature.params.pop();
            }
            let mut execution = self.contract_for_type(domain, &signature.return_type);
            execution.requires_trailing_block = scoped;
            self.by_domain[domain_index(domain)].insert(callee.clone(), id);
            self.operations.push(OperationSpec {
                id,
                domain,
                presentation: presentation(&callee),
                callee,
                signature,
                execution,
                constructor,
            });
        }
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
