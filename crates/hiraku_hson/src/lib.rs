//! Standalone Hiraku Script Object Notation (`hson`) and Binary HSON (`bhson`).

#![warn(unreachable_pub)]
#![cfg_attr(not(test), warn(clippy::expect_used))]

pub mod bhson;
pub mod cst;
pub mod hson;
pub mod lex;
pub mod limits;
pub mod span;

pub use cst::{
    CstDocument, FormatOptions, HsonPatcher, PatchError, format_document, format_source,
    format_source_with_options,
};
pub use hson::{
    HsonCommentKind, HsonCommentSpan, HsonError, HsonKeyStyle, HsonMap, HsonPathSegment,
    HsonSeqStyle, HsonSpanIndex, HsonStringStyle, HsonValue, SpannedHsonDocument,
    SpannedHsonElement, SpannedHsonEntry, SpannedHsonKind, SpannedHsonMap, SpannedHsonSeq,
    SpannedHsonSymbol, SpannedHsonValue, format_value, from_slice, from_spanned, from_str,
    from_value, parse, parse_spanned, to_string, to_value, to_vec,
};
pub use indexmap::IndexMap;
pub use span::Span;
