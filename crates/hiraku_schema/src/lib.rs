//! Pure-data Layer 1 declarative property, invocation, struct, enum, and plugin authoring schemas
//! for Hiraku's Universal Inspector architecture.
//!
//! `hiraku_schema` is intentionally free of `bevy`, VM, and closure dependencies so schemas can
//! travel unchanged across `hiraku_script`, `hiraku_engine::authoring`, `hiraku_ipc`,
//! `hiraku_editor`, and external plugin manifests (HSON / BHSON / JSON).

#![warn(unreachable_pub)]
#![cfg_attr(not(test), warn(clippy::expect_used))]

pub mod containers;
pub mod dimension;
pub mod domain;
pub mod identity;
pub mod literal;
pub mod meta;
pub mod numeric;
pub mod projection;

pub use containers::{
    CURRENT_SCHEMA_VERSION, EnumSchema, EnumVariantSchema, FluentCardinality,
    FluentModifierSchema, InvocationSchema, InvocationVariantSchema, PluginSchemaBundle,
    StructFieldSchema, StructSchema,
};
pub use dimension::{
    DimensionConstraints, DimensionEnumQualifier, DimensionPxSpelling, DimensionSpelling,
    DimensionUnit, DimensionValue, format_dimension_number, format_dimension_number_with_tolerance,
};
pub use domain::{
    AssetKind, CatalogDomain, ColorEncoding, ExpressionMode, PropertySchema, PropertySubType,
    RelativePathSegment, RelativePropPath, ScalarKind, ScopedCatalogQuery, StageElementKind,
    UnionMemberSchema, ValueDomain,
};
pub use identity::{
    CallableKey, CallableRole, EnumSchemaRef, ParamDecl, ParamId, ParamNames, ParameterOmission,
    ScriptDomain, SignatureKey, StructSchemaRef,
};
pub use literal::{DurationSyntax, NumericLiteral, PropertyLiteral};
pub use meta::{
    ConditionExpr, ConditionValue, EmptyContainerPolicy, LayoutHint, PreviewCapability,
    QuickPickSpec, RecordSemantics, TruthValue, UiMeta, eval_condition,
};
pub use numeric::{
    NumericContract, NumericPolicy, NumericRange, PropertyUnit, SchemaValidationError,
};
pub use projection::{ArgProjection, ChannelProjection, ProjectedProperty};
