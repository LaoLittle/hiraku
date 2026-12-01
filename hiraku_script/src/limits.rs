//! Admission ceilings shared by source compilation, execution, and snapshots.

pub(crate) const MAX_CALL_FRAMES: usize = 1024;
pub(crate) const MAX_GRAPH_VALUES: usize = 1_048_576;
pub(crate) const MAX_VALUE_DEPTH: usize = 128;
pub(crate) const MAX_VALUE_BYTES: usize = 64 * 1024 * 1024;
pub(crate) const MAX_SOURCE_BYTES: usize = 16 * 1024 * 1024;
pub(crate) const MAX_SYNTAX_NODES: usize = 262_144;
pub(crate) const MAX_SYNTAX_DEPTH: usize = 128;
pub(crate) const MAX_TYPE_WORK: usize = 4_194_304;

// Closure/heap envelopes add at most five containers per value level;
// enum schemas add four per type level. Fixed save metadata fits the slack.
pub(crate) const MAX_WIRE_DEPTH: usize = 5 * MAX_VALUE_DEPTH + 4 * MAX_SYNTAX_DEPTH + 64;

thread_local! {
    static SEMANTIC_VALUES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(crate) struct SemanticValueScope {
    _private: (),
}

/// Value/type serde visitors admit logical depth before opening this scope.
pub(crate) fn semantic_value_scope() -> SemanticValueScope {
    SEMANTIC_VALUES.with(|depth| depth.set(depth.get() + 1));
    SemanticValueScope { _private: () }
}

impl Drop for SemanticValueScope {
    fn drop(&mut self) {
        SEMANTIC_VALUES.with(|depth| depth.set(depth.get() - 1));
    }
}

pub(crate) fn serialization_depth_limit() -> usize {
    if SEMANTIC_VALUES.with(|depth| depth.get() != 0) {
        MAX_WIRE_DEPTH
    } else {
        MAX_VALUE_DEPTH
    }
}

pub(crate) fn deserialization_depth_limit() -> usize {
    if SEMANTIC_VALUES.with(|depth| depth.get() != 0) {
        // Each value edge can add one transparent Option visitor (portable
        // closure heaps and Optional::Some) without another wire container.
        MAX_WIRE_DEPTH + MAX_VALUE_DEPTH
    } else {
        // Transparent Option/newtype visitors add calls without wire containers.
        MAX_VALUE_DEPTH + 64
    }
}
