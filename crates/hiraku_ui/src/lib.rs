//! Compiler-assisted declarative UI, independent of the story engine.
mod compiler;
mod document;
mod property;
mod runtime;
pub use compiler::{CompositionPlan, RegionKind, RegionSite, UiCompiler};
pub use document::{
    SerializedUiDocument, UiCompileError, UiDocument, UiEntryMode, UiInvocationError,
    exported_ui_functions, format_component_ref, has_ui_component_exports, is_ui_node_type,
    parse_component_ref,
};
pub use property::{PropertyComputation, PropertyError};
pub use runtime::{CompositionError, compose};
#[cfg(test)]
mod tests;
