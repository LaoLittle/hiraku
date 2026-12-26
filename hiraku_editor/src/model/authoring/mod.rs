//! Engine contracts and per-document HKS facts shared by editor surfaces.
mod catalog;
mod discovery;
mod document_facts;
mod functions;
mod signatures;
mod types;

#[cfg(test)]
mod tests;

pub use catalog::{
    EngineCatalog, VersionedResolvedCatalog, call_site_callable_key, engine_catalog,
};
pub use discovery::{AuthoringIndex, ProfileKeyFacts, SaveSlotFacts, TypeResolution};
pub use document_facts::{DocumentFacts, ProfileValueKind, SymbolOccurrence};
pub use functions::{
    AuthoringFunctionSig, AuthoringParamSig, FunctionIndex, GlobalVarIndex, UiScreen,
    UiScreenIndex, VariableBinding,
};
pub use hiraku_engine::authoring::{
    AssetHint, EnumSchema, FluentCardinality, FluentPropertyMeta, ScriptDomain,
};
pub use signatures::{bind_invocation_call, call_shape_for_variant, subtype_to_asset_hint};
pub use types::{
    BuilderId, BuilderSpec, ConstructorId, ConstructorSpec, ExecutionContract, KeyValidationError,
    MethodId, MethodSpec, OperationCategory, OperationId, OperationSpec, ParamSpec, ParamValueKind,
    PresentationMeta, ResultContract, SignatureId, SignatureSpec, TypeId, TypeRef,
    group_profile_keys_by_prefix, validate_profile_key, validate_save_slot_key,
};
