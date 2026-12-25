//! Admission ceilings shared by source compilation, execution, and snapshots.

pub(crate) const MAX_CALL_FRAMES: usize = 1024;
pub(crate) const MAX_TYPE_WORK: usize = 4_194_304;

pub(crate) use hiraku_hson::limits::{
    MAX_GRAPH_VALUES, MAX_SOURCE_BYTES, MAX_SYNTAX_DEPTH, MAX_SYNTAX_NODES, MAX_VALUE_BYTES,
    MAX_VALUE_DEPTH, semantic_value_scope,
};
