//! Standalone Hiraku Script Object Notation (`hson`) and Binary HSON (`bhson`).

#![warn(unreachable_pub)]
#![cfg_attr(not(test), warn(clippy::expect_used))]

pub mod bhson;
pub mod hson;
pub mod lex;
pub mod limits;
pub mod span;

pub use hson::{
    HsonCommentKind, HsonCommentSpan, HsonError, HsonKeyStyle, HsonMap, HsonPathSegment,
    HsonSeqStyle, HsonSpanIndex, HsonStringStyle, HsonValue, SpannedHsonDocument,
    SpannedHsonElement, SpannedHsonEntry, SpannedHsonKind, SpannedHsonMap, SpannedHsonSeq,
    SpannedHsonSymbol, SpannedHsonValue, from_slice, from_str, from_value, parse, parse_spanned,
    to_string, to_value, to_vec,
};
pub use indexmap::IndexMap;
pub use span::Span;
