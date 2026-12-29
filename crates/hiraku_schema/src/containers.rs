//! Top-level callable, fluent modifier, struct, enum, and plugin bundle schema containers
//! (§5.2, §5.5, §6.5, §9.2, §10.1).

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::{
    domain::{PropertySchema, ValueDomain},
    identity::{
        CallableKey, CallableRole, EnumSchemaRef, ParamDecl, ParamId, ScriptDomain, SignatureKey,
        StructSchemaRef,
    },
    literal::PropertyLiteral,
    meta::{ConditionExpr, EmptyContainerPolicy, PreviewCapability, RecordSemantics},
    numeric::SchemaValidationError,
    projection::{ArgProjection, ProjectedProperty},
};

/// Current wire version of [`PluginSchemaBundle`].
pub const CURRENT_SCHEMA_VERSION: u32 = 1;

/// How a fluent builder modifier maps onto Inspector rows and collection widgets.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FluentCardinality {
    /// Single overrideable modifier (e.g. `.at(...)`, `.scale(...)`, `.time(...)`, `.volume(...)`).
    #[default]
    Singleton,
    /// Ordered repeatable list collected into a unified chip/list widget (e.g. `.pose(...)`).
    OrderedList,
    /// Mutually exclusive mode within a named group (e.g. `"visibility"` for `.show()` / `.hide()`).
    ExclusiveGroup(String),
    /// Sequential step whose relative order in the call chain must be preserved.
    Sequential,
}

impl FluentCardinality {
    pub fn validate(&self) -> Result<(), SchemaValidationError> {
        if let Self::ExclusiveGroup(group) = self
            && group.trim().is_empty()
        {
            return Err(SchemaValidationError::new(
                "FluentCardinality::ExclusiveGroup name must not be empty",
            ));
        }
        Ok(())
    }
}

/// One concrete overload signature of a callable or fluent modifier, together with its formal
/// parameter list and formal-parameter [`ProjectedProperty`] mappings (§4.6, §6.5).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InvocationVariantSchema {
    pub signature: SignatureKey,
    pub params: Vec<ParamDecl>,
    pub projections: Vec<ProjectedProperty>,
    pub return_type: String,
    pub doc: Option<String>,
}

impl InvocationVariantSchema {
    /// Number of logical Inspector properties exposed by this overload (used by API complexity lints, §3.3).
    pub fn logical_property_count(&self) -> usize {
        self.projections.len()
    }

    /// Formal value parameters (excluding trailing callable body slots) not covered by any projection.
    pub fn unprojected_value_params(&self) -> Vec<ParamId> {
        self.params
            .iter()
            .filter(|param| !param.is_trailing_callable)
            .map(|param| param.id)
            .filter(|id| {
                !self
                    .projections
                    .iter()
                    .any(|proj| proj.projection.covers_param(*id))
            })
            .collect()
    }

    /// True when every non-trailing-callable formal parameter is covered by a projection.
    pub fn has_complete_param_coverage(&self) -> bool {
        self.unprojected_value_params().is_empty()
    }

    /// Validates formal parameter numbering, trailing-default declaration rules (§4.4), disjoint
    /// `ParamId` projections, and all nested property schemas.
    pub fn validate(&self) -> Result<(), SchemaValidationError> {
        if self.signature.0.trim().is_empty() {
            return Err(SchemaValidationError::new(
                "InvocationVariantSchema.signature must not be empty",
            ));
        }
        if self.return_type.trim().is_empty() {
            return Err(SchemaValidationError::new(format!(
                "InvocationVariantSchema `{}` return_type must not be empty",
                self.signature
            )));
        }

        let mut saw_omittable = false;
        for (index, param) in self.params.iter().enumerate() {
            let expected_id = u16::try_from(index).map_err(|_| {
                SchemaValidationError::new("InvocationVariantSchema exceeds u16::MAX parameters")
            })?;
            if param.id != ParamId(expected_id) {
                return Err(SchemaValidationError::new(format!(
                    "InvocationVariantSchema `{}` parameter at index {index} has non-contiguous id {:?}",
                    self.signature, param.id
                )));
            }
            param.validate()?;
            if self.params[..index]
                .iter()
                .any(|prev| prev.names.external_label == param.names.external_label)
            {
                return Err(SchemaValidationError::new(format!(
                    "InvocationVariantSchema `{}` has duplicate external_label `{}`",
                    self.signature, param.names.external_label
                )));
            }
            if param.is_trailing_callable && index + 1 != self.params.len() {
                return Err(SchemaValidationError::new(format!(
                    "InvocationVariantSchema `{}` trailing callable `{}` must be the final parameter",
                    self.signature, param.names.external_label
                )));
            }
            if param.omission.is_omittable() {
                saw_omittable = true;
            } else if saw_omittable && !param.is_trailing_callable {
                return Err(SchemaValidationError::new(format!(
                    "InvocationVariantSchema `{}` required parameter `{}` cannot follow an omittable parameter",
                    self.signature, param.names.external_label
                )));
            }
        }

        let mut claimed_params: Vec<ParamId> = Vec::new();
        for (index, projected) in self.projections.iter().enumerate() {
            projected.validate(&self.params)?;
            if self.projections[..index]
                .iter()
                .any(|prev| prev.property.id == projected.property.id)
            {
                return Err(SchemaValidationError::new(format!(
                    "InvocationVariantSchema `{}` has duplicate projected property id `{}`",
                    self.signature, projected.property.id
                )));
            }
            for param_id in projected.projection.referenced_params() {
                if claimed_params.contains(&param_id) {
                    return Err(SchemaValidationError::new(format!(
                        "InvocationVariantSchema `{}` projects formal parameter {:?} in multiple projections",
                        self.signature, param_id
                    )));
                }
                claimed_params.push(param_id);
            }
            match &projected.projection {
                ArgProjection::Single { param: param_id } => {
                    if let Some(param) = self.params.get(param_id.index())
                        && let Some(default_const) = param.omission.default_const()
                    {
                        projected.property.validate_literal(default_const)?;
                    }
                }
                ArgProjection::RecordExpand {
                    param: param_id,
                    schema,
                } => {
                    if let Some(param) = self.params.get(param_id.index())
                        && let Some(default_const) = param.omission.default_const()
                    {
                        let record_prop = PropertySchema::new(
                            param.names.external_label.clone(),
                            ValueDomain::Struct(schema.clone()),
                        );
                        record_prop.validate_literal(default_const)?;
                    }
                }
                ArgProjection::Composite { .. } => {}
            }
        }
        for param in &self.params {
            if let Some(default_const) = param.omission.default_const()
                && !claimed_params.contains(&param.id)
                && !matches!(param.domain, ValueDomain::Dimension)
            {
                let unprojected_prop =
                    PropertySchema::new(param.names.external_label.clone(), param.domain.clone());
                unprojected_prop.validate_literal(default_const)?;
            }
        }
        Ok(())
    }

    /// Validates [`Self::validate`] AND requires 100% of non-trailing-callable formal parameters
    /// to be covered by exactly one [`ProjectedProperty`] (§3.3, §4.6).
    pub fn validate_complete_coverage(&self) -> Result<(), SchemaValidationError> {
        self.validate()?;
        let unprojected = self.unprojected_value_params();
        if !unprojected.is_empty() {
            return Err(SchemaValidationError::new(format!(
                "InvocationVariantSchema `{}` leaves formal parameters unprojected: {:?}",
                self.signature, unprojected
            )));
        }
        Ok(())
    }
}

/// Authoring schema for a chainable fluent builder method (e.g. `.pose(...)`, `.tint(...)`, `.time(...)`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FluentModifierSchema {
    pub method_name: String,
    pub receiver_type: String,
    pub return_type: String,
    pub label: String,
    pub group: Option<String>,
    pub doc: Option<String>,
    pub pinned: bool,
    pub cardinality: FluentCardinality,
    pub order: i32,
    pub is_terminal: bool,
    pub is_statement_commit: bool,
    pub preview: PreviewCapability,
    pub visible_when: Option<ConditionExpr>,
    pub enabled_when: Option<ConditionExpr>,
    pub active_when: Option<ConditionExpr>,
    pub overloads: Vec<InvocationVariantSchema>,
}

impl FluentModifierSchema {
    pub fn validate(&self) -> Result<(), SchemaValidationError> {
        if self.method_name.trim().is_empty() {
            return Err(SchemaValidationError::new(
                "FluentModifierSchema.method_name must not be empty",
            ));
        }
        if self.receiver_type.trim().is_empty() {
            return Err(SchemaValidationError::new(format!(
                "FluentModifierSchema `{}` receiver_type must not be empty",
                self.method_name
            )));
        }
        if self.return_type.trim().is_empty() {
            return Err(SchemaValidationError::new(format!(
                "FluentModifierSchema `{}` return_type must not be empty",
                self.method_name
            )));
        }
        if self.label.trim().is_empty() {
            return Err(SchemaValidationError::new(format!(
                "FluentModifierSchema `{}` label must not be empty",
                self.method_name
            )));
        }
        self.cardinality.validate()?;
        for condition in [&self.visible_when, &self.enabled_when, &self.active_when]
            .into_iter()
            .flatten()
        {
            condition.validate()?;
        }
        if self.overloads.is_empty() {
            return Err(SchemaValidationError::new(format!(
                "FluentModifierSchema `{}` must declare at least one overload",
                self.method_name
            )));
        }
        validate_unique_overloads(&self.method_name, &self.overloads)
    }
}

/// Top-level callable invocation schema preserving distinct overloads and fluent modifier metadata (§6.5).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InvocationSchema {
    pub callable: CallableKey,
    pub display_name: String,
    pub category: Option<String>,
    pub icon: Option<String>,
    pub doc: Option<String>,
    pub role: CallableRole,
    pub is_awaitable: bool,
    pub is_statement_commit: bool,
    pub preview: PreviewCapability,
    pub overloads: Vec<InvocationVariantSchema>,
    pub fluent_modifiers: Vec<FluentModifierSchema>,
}

impl InvocationSchema {
    pub fn overload(&self, key: &SignatureKey) -> Option<&InvocationVariantSchema> {
        self.overloads.iter().find(|variant| &variant.signature == key)
    }

    pub fn fluent_modifier(&self, method_name: &str) -> Option<&FluentModifierSchema> {
        self.fluent_modifiers
            .iter()
            .find(|modifier| modifier.method_name == method_name)
    }

    pub fn validate(&self) -> Result<(), SchemaValidationError> {
        self.callable.validate()?;
        if self.display_name.trim().is_empty() {
            return Err(SchemaValidationError::new(format!(
                "InvocationSchema `{}` display_name must not be empty",
                self.callable
            )));
        }
        if self.overloads.is_empty() {
            return Err(SchemaValidationError::new(format!(
                "InvocationSchema `{}` must declare at least one overload",
                self.callable
            )));
        }
        validate_unique_overloads(&self.callable.qualified_name(), &self.overloads)?;
        for (index, modifier) in self.fluent_modifiers.iter().enumerate() {
            modifier.validate()?;
            if self.fluent_modifiers[..index].iter().any(|prev| {
                prev.receiver_type == modifier.receiver_type
                    && prev.method_name == modifier.method_name
            }) {
                return Err(SchemaValidationError::new(format!(
                    "InvocationSchema `{}` has duplicate fluent modifier `{}::{}`",
                    self.callable, modifier.receiver_type, modifier.method_name
                )));
            }
        }
        Ok(())
    }
}

fn validate_unique_overloads(
    owner: &str,
    overloads: &[InvocationVariantSchema],
) -> Result<(), SchemaValidationError> {
    for (index, variant) in overloads.iter().enumerate() {
        variant.validate()?;
        if overloads[..index]
            .iter()
            .any(|prev| prev.signature == variant.signature)
        {
            return Err(SchemaValidationError::new(format!(
                "`{owner}` declares duplicate overload signature `{}`",
                variant.signature
            )));
        }
    }
    Ok(())
}

/// One declared field inside a [`StructSchema`], separating semantic construction defaults from
/// UI suggestions (§5.2, §5.5).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StructFieldSchema {
    pub name: String,
    pub property: PropertySchema,
    pub required: bool,
    /// Semantic default materialized during complete construction or HSON loading when omitted
    /// (ignored under [`RecordSemantics::SparseMerge`]).
    pub default_const: Option<PropertyLiteral>,
}

impl StructFieldSchema {
    pub fn validate(&self) -> Result<(), SchemaValidationError> {
        if self.name.trim().is_empty() {
            return Err(SchemaValidationError::new(
                "StructFieldSchema.name must not be empty",
            ));
        }
        self.property.validate()?;
        if let Some(default_const) = &self.default_const {
            self.property.validate_literal(default_const)?;
        }
        Ok(())
    }
}

/// Top-level schema for an HKS `struct`, `.{ ... }` `PartialRecord` patch, or `.hson` document object.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StructSchema {
    pub id: StructSchemaRef,
    pub public_name: String,
    pub domain: ScriptDomain,
    pub module: Option<String>,
    pub doc: Option<String>,
    pub semantics: RecordSemantics,
    pub empty_container_policy: EmptyContainerPolicy,
    pub fields: Vec<StructFieldSchema>,
}

impl StructSchema {
    pub fn field(&self, name: &str) -> Option<&StructFieldSchema> {
        self.fields.iter().find(|field| field.name == name)
    }

    pub fn validate(&self) -> Result<(), SchemaValidationError> {
        if self.id.0.trim().is_empty() {
            return Err(SchemaValidationError::new(
                "StructSchema.id must not be empty",
            ));
        }
        if self.public_name.trim().is_empty() {
            return Err(SchemaValidationError::new(format!(
                "StructSchema `{}` public_name must not be empty",
                self.id
            )));
        }
        for (index, field) in self.fields.iter().enumerate() {
            field.validate()?;
            if self.fields[..index]
                .iter()
                .any(|prev| prev.name == field.name)
            {
                return Err(SchemaValidationError::new(format!(
                    "StructSchema `{}` declares duplicate field `{}`",
                    self.id, field.name
                )));
            }
        }
        Ok(())
    }
}

/// One variant of an [`EnumSchema`], supporting both unit symbols (`.linear`) and payload
/// constructors (`.abs(x, y)`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EnumVariantSchema {
    pub name: String,
    pub label: String,
    pub doc: Option<String>,
    pub payload: Vec<PropertySchema>,
}

impl EnumVariantSchema {
    pub fn unit(name: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            label: label.into(),
            doc: None,
            payload: Vec::new(),
        }
    }

    pub fn is_unit(&self) -> bool {
        self.payload.is_empty()
    }

    pub fn validate(&self) -> Result<(), SchemaValidationError> {
        if self.name.trim().is_empty() {
            return Err(SchemaValidationError::new(
                "EnumVariantSchema.name must not be empty",
            ));
        }
        if self.label.trim().is_empty() {
            return Err(SchemaValidationError::new(format!(
                "EnumVariantSchema `{}` label must not be empty",
                self.name
            )));
        }
        for (index, prop) in self.payload.iter().enumerate() {
            prop.validate()?;
            if self.payload[..index].iter().any(|prev| prev.id == prop.id) {
                return Err(SchemaValidationError::new(format!(
                    "EnumVariantSchema `{}` declares duplicate payload property `{}`",
                    self.name, prop.id
                )));
            }
        }
        Ok(())
    }
}

/// Top-level nominal enum schema (§6.1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EnumSchema {
    pub id: EnumSchemaRef,
    pub public_name: String,
    pub domain: ScriptDomain,
    pub module: Option<String>,
    pub doc: Option<String>,
    pub variants: Vec<EnumVariantSchema>,
}

impl EnumSchema {
    pub fn variant(&self, name: &str) -> Option<&EnumVariantSchema> {
        let target = name.trim_start_matches('.');
        self.variants.iter().find(|variant| variant.name == target)
    }

    pub fn validate(&self) -> Result<(), SchemaValidationError> {
        if self.id.0.trim().is_empty() {
            return Err(SchemaValidationError::new(
                "EnumSchema.id must not be empty",
            ));
        }
        if self.public_name.trim().is_empty() {
            return Err(SchemaValidationError::new(format!(
                "EnumSchema `{}` public_name must not be empty",
                self.id
            )));
        }
        if self.variants.is_empty() {
            return Err(SchemaValidationError::new(format!(
                "EnumSchema `{}` must declare at least one variant",
                self.id
            )));
        }
        for (index, variant) in self.variants.iter().enumerate() {
            variant.validate()?;
            if self.variants[..index]
                .iter()
                .any(|prev| prev.name == variant.name)
            {
                return Err(SchemaValidationError::new(format!(
                    "EnumSchema `{}` declares duplicate variant `{}`",
                    self.id, variant.name
                )));
            }
        }
        Ok(())
    }
}

/// Versioned pure-data schema manifest exported by built-in modules, project analysis, or external
/// WASM / dynamic-library plugins (§10.1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PluginSchemaBundle {
    pub schema_version: u32,
    pub plugin_id: String,
    pub plugin_version: String,
    pub required_host_capabilities: Vec<String>,
    pub invocations: Vec<InvocationSchema>,
    pub structs: IndexMap<StructSchemaRef, StructSchema>,
    pub enums: IndexMap<EnumSchemaRef, EnumSchema>,
}

impl PluginSchemaBundle {
    pub fn new(plugin_id: impl Into<String>, plugin_version: impl Into<String>) -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            plugin_id: plugin_id.into(),
            plugin_version: plugin_version.into(),
            required_host_capabilities: Vec::new(),
            invocations: Vec::new(),
            structs: IndexMap::new(),
            enums: IndexMap::new(),
        }
    }

    pub fn invocation(&self, key: &CallableKey) -> Option<&InvocationSchema> {
        self.invocations.iter().find(|inv| &inv.callable == key)
    }

    pub fn struct_schema(&self, id: &StructSchemaRef) -> Option<&StructSchema> {
        self.structs.get(id)
    }

    pub fn enum_schema(&self, id: &EnumSchemaRef) -> Option<&EnumSchema> {
        self.enums.get(id)
    }

    /// Validates version, uniqueness, numeric policies, formal-parameter projections, and all
    /// member schemas (allowing `StructSchemaRef` / `EnumSchemaRef` references to host catalog types).
    pub fn validate(&self) -> Result<(), SchemaValidationError> {
        if self.schema_version != CURRENT_SCHEMA_VERSION {
            return Err(SchemaValidationError::new(format!(
                "unsupported PluginSchemaBundle schema_version {} (expected {})",
                self.schema_version, CURRENT_SCHEMA_VERSION
            )));
        }
        if self.plugin_id.trim().is_empty() {
            return Err(SchemaValidationError::new(
                "PluginSchemaBundle.plugin_id must not be empty",
            ));
        }
        if self.plugin_version.trim().is_empty() {
            return Err(SchemaValidationError::new(
                "PluginSchemaBundle.plugin_version must not be empty",
            ));
        }
        for (index, invocation) in self.invocations.iter().enumerate() {
            invocation.validate()?;
            if self.invocations[..index]
                .iter()
                .any(|prev| prev.callable == invocation.callable)
            {
                return Err(SchemaValidationError::new(format!(
                    "PluginSchemaBundle `{}` declares duplicate callable `{}`",
                    self.plugin_id, invocation.callable
                )));
            }
        }
        for (key, schema) in &self.structs {
            if key != &schema.id {
                return Err(SchemaValidationError::new(format!(
                    "PluginSchemaBundle structs key `{key}` mismatches StructSchema.id `{}`",
                    schema.id
                )));
            }
            schema.validate()?;
        }
        for (key, schema) in &self.enums {
            if key != &schema.id {
                return Err(SchemaValidationError::new(format!(
                    "PluginSchemaBundle enums key `{key}` mismatches EnumSchema.id `{}`",
                    schema.id
                )));
            }
            schema.validate()?;
        }
        // Context-aware recursive validation of literals against StructSchema and EnumSchema
        // definitions present in this bundle (R2-P1-12).
        for invocation in &self.invocations {
            for overload in &invocation.overloads {
                self.validate_variant_literals_in_context(overload)?;
            }
            for modifier in &invocation.fluent_modifiers {
                for overload in &modifier.overloads {
                    self.validate_variant_literals_in_context(overload)?;
                }
            }
        }
        for schema in self.structs.values() {
            for field in &schema.fields {
                field
                    .property
                    .validate_nested_literals_with_context(&self.structs, &self.enums)?;
                if let Some(default_const) = &field.default_const {
                    field.property.validate_literal_with_context(
                        default_const,
                        Some(&self.structs),
                        Some(&self.enums),
                    )?;
                }
            }
        }
        for schema in self.enums.values() {
            for variant in &schema.variants {
                for prop in &variant.payload {
                    prop.validate_nested_literals_with_context(&self.structs, &self.enums)?;
                }
            }
        }
        Ok(())
    }

    fn validate_variant_literals_in_context(
        &self,
        variant: &InvocationVariantSchema,
    ) -> Result<(), SchemaValidationError> {
        let mut covered_single_or_record: Vec<ParamId> = Vec::new();
        for projected in &variant.projections {
            projected
                .property
                .validate_nested_literals_with_context(&self.structs, &self.enums)?;
            match &projected.projection {
                ArgProjection::Single { param: param_id } => {
                    covered_single_or_record.push(*param_id);
                    if let Some(param) = variant.params.get(param_id.index())
                        && let Some(default_const) = param.omission.default_const()
                    {
                        projected.property.validate_literal_with_context(
                            default_const,
                            Some(&self.structs),
                            Some(&self.enums),
                        )?;
                    }
                }
                ArgProjection::RecordExpand {
                    param: param_id,
                    schema,
                } => {
                    covered_single_or_record.push(*param_id);
                    if let Some(param) = variant.params.get(param_id.index())
                        && let Some(default_const) = param.omission.default_const()
                    {
                        let record_prop = PropertySchema::new(
                            param.names.external_label.clone(),
                            ValueDomain::Struct(schema.clone()),
                        );
                        record_prop.validate_literal_with_context(
                            default_const,
                            Some(&self.structs),
                            Some(&self.enums),
                        )?;
                    }
                }
                ArgProjection::Composite { channels } => {
                    for ch in channels {
                        covered_single_or_record.push(ch.param);
                    }
                }
            }
        }
        for param in &variant.params {
            if let Some(default_const) = param.omission.default_const()
                && !covered_single_or_record.contains(&param.id)
                && !matches!(param.domain, ValueDomain::Dimension)
            {
                let unprojected_prop =
                    PropertySchema::new(param.names.external_label.clone(), param.domain.clone());
                unprojected_prop.validate_literal_with_context(
                    default_const,
                    Some(&self.structs),
                    Some(&self.enums),
                )?;
            }
        }
        Ok(())
    }

    /// Runs [`Self::validate`] and additionally requires all referenced `StructSchemaRef` and
    /// `EnumSchemaRef` targets to resolve within this bundle itself.
    pub fn validate_self_contained(&self) -> Result<(), SchemaValidationError> {
        self.validate()?;
        let check_domain = |domain: &ValueDomain| -> Result<(), SchemaValidationError> {
            self.check_domain_refs(domain)
        };
        for invocation in &self.invocations {
            for overload in &invocation.overloads {
                self.check_variant_refs(overload)?;
            }
            for modifier in &invocation.fluent_modifiers {
                for overload in &modifier.overloads {
                    self.check_variant_refs(overload)?;
                }
            }
        }
        for schema in self.structs.values() {
            for field in &schema.fields {
                check_domain(&field.property.domain)?;
            }
        }
        for schema in self.enums.values() {
            for variant in &schema.variants {
                for prop in &variant.payload {
                    check_domain(&prop.domain)?;
                }
            }
        }
        Ok(())
    }

    fn check_variant_refs(
        &self,
        variant: &InvocationVariantSchema,
    ) -> Result<(), SchemaValidationError> {
        for param in &variant.params {
            self.check_domain_refs(&param.domain)?;
        }
        for projected in &variant.projections {
            if let ArgProjection::RecordExpand { schema, .. } = &projected.projection
                && !self.structs.contains_key(schema)
            {
                return Err(SchemaValidationError::new(format!(
                    "unresolved StructSchemaRef `{schema}` in RecordExpand projection"
                )));
            }
            self.check_domain_refs(&projected.property.domain)?;
        }
        Ok(())
    }

    fn check_domain_refs(&self, domain: &ValueDomain) -> Result<(), SchemaValidationError> {
        match domain {
            ValueDomain::Struct(schema_ref) => {
                if !self.structs.contains_key(schema_ref) {
                    return Err(SchemaValidationError::new(format!(
                        "unresolved StructSchemaRef `{schema_ref}`"
                    )));
                }
                Ok(())
            }
            ValueDomain::Enum(schema_ref) => {
                if !self.enums.contains_key(schema_ref) {
                    return Err(SchemaValidationError::new(format!(
                        "unresolved EnumSchemaRef `{schema_ref}`"
                    )));
                }
                Ok(())
            }
            ValueDomain::Union { members } => {
                for member in members {
                    self.check_domain_refs(&member.schema.domain)?;
                }
                Ok(())
            }
            ValueDomain::Optional(inner) => self.check_domain_refs(&inner.domain),
            ValueDomain::List { item, .. } => self.check_domain_refs(&item.domain),
            ValueDomain::Map { value, .. } => self.check_domain_refs(&value.domain),
            ValueDomain::Bool
            | ValueDomain::Int
            | ValueDomain::Float
            | ValueDomain::String
            | ValueDomain::Dimension
            | ValueDomain::VecN { .. }
            | ValueDomain::Color => Ok(()),
        }
    }

    /// Encode this bundle to formatted `.hson` text.
    pub fn to_hson_string(&self) -> Result<String, hiraku_hson::HsonError> {
        hiraku_hson::to_string(self)
    }

    /// Decode a bundle from `.hson` text.
    pub fn from_hson_str(source: &str) -> Result<Self, hiraku_hson::HsonError> {
        hiraku_hson::from_str(source)
    }

    /// Encode this bundle to binary `.bhson` wire bytes.
    pub fn to_bhson_vec(&self) -> Result<Vec<u8>, hiraku_hson::bhson::BhsonError> {
        hiraku_hson::bhson::to_vec(self)
    }

    /// Decode a bundle from binary `.bhson` wire bytes.
    pub fn from_bhson_slice(bytes: &[u8]) -> Result<Self, hiraku_hson::bhson::BhsonError> {
        hiraku_hson::bhson::from_slice(bytes)
    }
}
