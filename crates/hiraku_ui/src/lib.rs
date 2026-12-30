//! Compiler-assisted declarative UI, independent of the story engine.
mod analysis;
mod compiler;
mod document;
mod property;
mod runtime;
pub use analysis::{
    CallableAccess, CallableKey, GlobalFieldAccess, analyze_callable_access, callable_key,
    collect_module_referenced_globals,
};
pub use compiler::{CompositionPlan, RegionKind, RegionSite, UiCompiler};
pub use document::{
    SerializedUiDocument, UiCompileError, UiDocument, UiEntryMode, UiInvocationError,
    exported_ui_functions, format_component_ref, has_ui_component_exports, is_ui_node_type,
    parse_component_ref,
};
pub use property::{PropertyComputation, PropertyError};
pub use runtime::{CompositionError, compose, compose_prepared};
#[cfg(test)]
mod tests;
