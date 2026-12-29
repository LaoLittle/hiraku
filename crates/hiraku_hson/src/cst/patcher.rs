//! Comment-preserving, whitespace-preserving, key-order-preserving [`HsonPatcher`].

use std::fmt;

use super::{
    CstDocument, CstElement, CstEnum, CstMap, CstMapEntry, CstNumberValue, CstSeq, CstToken,
    CstTokenKind, CstValue, TriviaKind, TriviaPiece,
};
use crate::hson::{
    HsonError, HsonKeyStyle, HsonPathSegment, HsonSeqStyle, HsonStringStyle, HsonValue,
    IterativeHsonDrop, escaped_double_quoted_len, escaped_single_quoted_len, format_hson_float,
    is_valid_enum_qualifier,
};

const MAX_INDENT_UNIT_BYTES: usize = 16;
const MAX_SYNTHETIC_INDENT_BYTES: usize = 64;

struct BuildBudget {
    max_depth: usize,
    tokens_left: usize,
    bytes_left: usize,
}

impl BuildBudget {
    fn for_document(existing_tokens: usize, existing_bytes: usize) -> Self {
        Self {
            max_depth: crate::limits::MAX_SYNTAX_DEPTH,
            tokens_left: crate::limits::MAX_SYNTAX_NODES.saturating_sub(existing_tokens),
            bytes_left: crate::limits::MAX_SOURCE_BYTES.saturating_sub(existing_bytes),
        }
    }

    fn check_depth(&self, depth: usize) -> Result<(), PatchError> {
        if depth >= self.max_depth {
            return Err(PatchError::InvalidValue(
                "nesting exceeds depth budget".into(),
            ));
        }
        Ok(())
    }

    fn charge_tokens(&mut self, tokens: usize) -> Result<(), PatchError> {
        self.tokens_left = self
            .tokens_left
            .checked_sub(tokens)
            .ok_or_else(|| PatchError::InvalidValue("syntax work budget exceeded".into()))?;
        Ok(())
    }

    fn charge_bytes(&mut self, bytes: usize) -> Result<(), PatchError> {
        self.bytes_left = self
            .bytes_left
            .checked_sub(bytes)
            .ok_or_else(|| PatchError::InvalidValue("document exceeds byte budget".into()))?;
        Ok(())
    }

    fn charge_value(&mut self, depth: usize, tokens: usize, bytes: usize) -> Result<(), PatchError> {
        self.check_depth(depth)?;
        self.charge_tokens(tokens)?;
        self.charge_bytes(bytes)
    }

    fn check_children(
        &self,
        count: usize,
        child_depth: usize,
        min_tokens_each: usize,
        min_bytes_each: usize,
    ) -> Result<(), PatchError> {
        if count == 0 {
            return Ok(());
        }
        self.check_depth(child_depth)?;
        let min_tokens = count
            .checked_mul(min_tokens_each)
            .ok_or_else(|| PatchError::InvalidValue("syntax work budget exceeded".into()))?;
        if min_tokens > self.tokens_left {
            return Err(PatchError::InvalidValue(
                "syntax work budget exceeded".into(),
            ));
        }
        let min_bytes = count
            .checked_mul(min_bytes_each)
            .ok_or_else(|| PatchError::InvalidValue("document exceeds byte budget".into()))?;
        if min_bytes > self.bytes_left {
            return Err(PatchError::InvalidValue(
                "document exceeds byte budget".into(),
            ));
        }
        Ok(())
    }
}

/// Pre-validates an entire [`HsonValue`] tree before mutating or cloning any CST subtree (R2-P1-10).
fn prevalidate_hson_value(
    value: &HsonValue,
    depth: usize,
    max_depth: usize,
    tokens_left: &mut usize,
    bytes_left: &mut usize,
) -> Result<(), PatchError> {
    if depth >= max_depth {
        return Err(PatchError::InvalidValue(
            "nesting exceeds depth budget".into(),
        ));
    }
    let charge = |tokens: usize,
                  bytes: usize,
                  tokens_left: &mut usize,
                  bytes_left: &mut usize|
     -> Result<(), PatchError> {
        *tokens_left = tokens_left
            .checked_sub(tokens)
            .ok_or_else(|| PatchError::InvalidValue("syntax work budget exceeded".into()))?;
        *bytes_left = bytes_left
            .checked_sub(bytes)
            .ok_or_else(|| PatchError::InvalidValue("document exceeds byte budget".into()))?;
        Ok(())
    };
    match value {
        HsonValue::Null => charge(1, 4, tokens_left, bytes_left),
        HsonValue::Bool(b) => charge(1, if *b { 4 } else { 5 }, tokens_left, bytes_left),
        HsonValue::Integer(n) => {
            if *n < 0 {
                charge(2, n.unsigned_abs().to_string().len() + 1, tokens_left, bytes_left)
            } else {
                charge(1, n.to_string().len(), tokens_left, bytes_left)
            }
        }
        HsonValue::Unsigned(n) => charge(1, n.to_string().len(), tokens_left, bytes_left),
        HsonValue::Float(n) => {
            if !n.is_finite() {
                return Err(PatchError::InvalidValue(
                    "HSON numbers must be finite".into(),
                ));
            }
            let text = format_hson_float(*n);
            charge(
                if text.starts_with('-') { 2 } else { 1 },
                text.len(),
                tokens_left,
                bytes_left,
            )
        }
        HsonValue::String(s) => charge(1, escaped_double_quoted_len(s), tokens_left, bytes_left),
        HsonValue::Enum {
            type_name,
            variant,
            payload,
        } => {
            if let Some(ty) = type_name
                && !is_valid_enum_qualifier(ty)
            {
                return Err(PatchError::InvalidValue(format!(
                    "invalid or reserved enum type name `{ty}`"
                )));
            }
            if !is_identifier(variant) {
                return Err(PatchError::InvalidValue(format!(
                    "invalid enum variant `{variant}`"
                )));
            }
            let mut base_tokens = 2usize + usize::from(type_name.is_some());
            let mut base_bytes = type_name.as_ref().map_or(0, String::len) + 1 + variant.len();
            if !payload.is_empty() {
                base_tokens = base_tokens
                    .checked_add(2)
                    .and_then(|n| n.checked_add(payload.len().saturating_sub(1)))
                    .ok_or_else(|| PatchError::InvalidValue("syntax work budget exceeded".into()))?;
                base_bytes = base_bytes
                    .checked_add(2)
                    .and_then(|n| n.checked_add(payload.len().saturating_sub(1)))
                    .ok_or_else(|| PatchError::InvalidValue("document exceeds byte budget".into()))?;
            }
            charge(base_tokens, base_bytes, tokens_left, bytes_left)?;
            for item in payload {
                prevalidate_hson_value(item, depth + 1, max_depth, tokens_left, bytes_left)?;
            }
            Ok(())
        }
        HsonValue::Array(items) => {
            let base_tokens = 2usize
                .checked_add(items.len().saturating_sub(1))
                .ok_or_else(|| PatchError::InvalidValue("syntax work budget exceeded".into()))?;
            let base_bytes = 2usize
                .checked_add(items.len().saturating_sub(1))
                .ok_or_else(|| PatchError::InvalidValue("document exceeds byte budget".into()))?;
            charge(base_tokens, base_bytes, tokens_left, bytes_left)?;
            for item in items {
                prevalidate_hson_value(item, depth + 1, max_depth, tokens_left, bytes_left)?;
            }
            Ok(())
        }
        HsonValue::Map(entries) => {
            // `.` + `{` + `}` plus at least key + `:` per entry
            let base_tokens = entries
                .len()
                .checked_mul(2)
                .and_then(|n| n.checked_add(3))
                .ok_or_else(|| PatchError::InvalidValue("syntax work budget exceeded".into()))?;
            charge(base_tokens, 3, tokens_left, bytes_left)?;
            for (k, v) in entries {
                let key_bytes = formatted_key_len(k, None);
                charge(0, key_bytes.saturating_add(2), tokens_left, bytes_left)?;
                prevalidate_hson_value(v, depth + 1, max_depth, tokens_left, bytes_left)?;
            }
            Ok(())
        }
    }
}

fn clamp_synthetic_indent(indent: &str) -> &str {
    if indent.len() <= MAX_SYNTHETIC_INDENT_BYTES {
        return indent;
    }
    let mut end = MAX_SYNTHETIC_INDENT_BYTES;
    while end > 0 && !indent.is_char_boundary(end) {
        end -= 1;
    }
    &indent[..end]
}

fn hson_values_exact_equal(a: &HsonValue, b: &HsonValue) -> bool {
    match (a, b) {
        (HsonValue::Null, HsonValue::Null) => true,
        (HsonValue::Bool(x), HsonValue::Bool(y)) => x == y,
        (HsonValue::Integer(x), HsonValue::Integer(y)) => x == y,
        (HsonValue::Unsigned(x), HsonValue::Unsigned(y)) => x == y,
        (HsonValue::Float(x), HsonValue::Float(y)) => x.to_bits() == y.to_bits(),
        (HsonValue::String(x), HsonValue::String(y)) => x == y,
        (
            HsonValue::Enum {
                type_name: ta,
                variant: va,
                payload: pa,
            },
            HsonValue::Enum {
                type_name: tb,
                variant: vb,
                payload: pb,
            },
        ) => {
            ta == tb
                && va == vb
                && pa.len() == pb.len()
                && pa
                    .iter()
                    .zip(pb.iter())
                    .all(|(x, y)| hson_values_exact_equal(x, y))
        }
        (HsonValue::Array(xa), HsonValue::Array(xb)) => {
            xa.len() == xb.len()
                && xa
                    .iter()
                    .zip(xb.iter())
                    .all(|(x, y)| hson_values_exact_equal(x, y))
        }
        (HsonValue::Map(ma), HsonValue::Map(mb)) => {
            ma.len() == mb.len()
                && ma
                    .iter()
                    .zip(mb.iter())
                    .all(|((ka, va), (kb, vb))| ka == kb && hson_values_exact_equal(va, vb))
        }
        _ => false,
    }
}

/// Errors produced by [`HsonPatcher`] operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PatchError {
    /// Failed to parse the initial HSON document.
    Parse(HsonError),
    /// Path was empty where at least one segment was required.
    EmptyPath,
    /// An intermediate container segment did not exist.
    MissingContainer(String),
    /// An intermediate segment pointed to a non-container or mismatched container kind.
    WrongContainerKind(String),
    /// Sequence index was out of bounds.
    IndexOutOfBounds { index: usize, len: usize },
    /// Attempted to `insert` a key that already exists in the target map.
    KeyAlreadyExists(String),
    /// Target key was not found (e.g. for `rename_key`).
    KeyNotFound(String),
    /// Replacement [`HsonValue`] could not be encoded as valid HSON (e.g. NaN float or invalid enum ident).
    InvalidValue(String),
}

impl fmt::Display for PatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse(err) => write!(f, "HSON parse error: {err}"),
            Self::EmptyPath => f.write_str("patch path cannot be empty"),
            Self::MissingContainer(seg) => write!(f, "missing parent container `{seg}`"),
            Self::WrongContainerKind(msg) => f.write_str(msg),
            Self::IndexOutOfBounds { index, len } => {
                write!(f, "sequence index {index} out of bounds (len {len})")
            }
            Self::KeyAlreadyExists(key) => write!(f, "map key `{key}` already exists"),
            Self::KeyNotFound(key) => write!(f, "map key `{key}` not found"),
            Self::InvalidValue(msg) => write!(f, "invalid HSON value: {msg}"),
        }
    }
}

impl std::error::Error for PatchError {}

impl From<HsonError> for PatchError {
    fn from(err: HsonError) -> Self {
        Self::Parse(err)
    }
}

/// Comment-preserving, lossless-CST patcher for `.hson` documents.
///
/// Updates, inserts, removes, and renames fields by path while preserving surrounding
/// comments, line endings (LF / CRLF), indentation, key ordering, and delimiter styles
/// (such as tuple `(w, h)` vs list `[w, h]` and quoted vs bare keys).
#[derive(Clone, Debug)]
pub struct HsonPatcher {
    doc: CstDocument,
    line_ending: &'static str,
    indent_unit: String,
    document_multiline: bool,
}

impl HsonPatcher {
    /// Parse `source` into a lossless CST ready for comment-preserving edits.
    pub fn parse(source: &str) -> Result<Self, PatchError> {
        let doc = CstDocument::parse(source)?;
        Ok(Self::from_document(doc))
    }

    /// Wrap an already-parsed [`CstDocument`].
    pub fn from_document(doc: CstDocument) -> Self {
        let line_ending = doc.detect_line_ending();
        let document_multiline = doc.is_multiline();
        let indent_unit = detect_document_indent_unit(&doc);
        Self {
            doc,
            line_ending,
            indent_unit,
            document_multiline,
        }
    }

    /// Borrow the underlying [`CstDocument`].
    pub fn document(&self) -> &CstDocument {
        &self.doc
    }

    /// Render the patched document back to HSON source text.
    pub fn to_source(&self) -> String {
        self.doc.to_source()
    }

    /// Consume the patcher and return the patched HSON source text.
    pub fn finish(self) -> String {
        self.doc.to_source()
    }

    /// Set a field or element at `path`.
    ///
    /// - If the target exists (map field or sequence element), replaces its value in place
    ///   while preserving comments, indentation, key order, and delimiter style.
    /// - If the parent is a map and the final [`HsonPathSegment::Field`] does not exist yet,
    ///   inserts the new field cleanly into that map.
    pub fn set(&mut self, path: &[HsonPathSegment<'_>], value: HsonValue) -> Result<(), PatchError> {
        let value_guard = IterativeHsonDrop(value);
        let value = &value_guard.0;
        let Some((last, parent_path)) = path.split_last() else {
            return Err(PatchError::EmptyPath);
        };
        let parent_indent = self.compute_container_indent(parent_path);
        let nl = self.line_ending;
        let indent_unit = self.indent_unit.clone();
        let doc_multiline = self.document_multiline;
        let base_depth = parent_path.len() + 1;
        let doc_tokens = self.doc.syntax_token_count();
        let doc_bytes = self.doc.byte_len();

        let parent = resolve_value_mut(&mut self.doc.root, parent_path)?;
        match *last {
            HsonPathSegment::Field(key) => {
                let map = parent.as_map_mut().ok_or_else(|| {
                    PatchError::WrongContainerKind(format!(
                        "cannot access field `{key}` on non-map value"
                    ))
                })?;
                if let Some(entry) = map.get_mut(key) {
                    let old_tokens = entry.value.syntax_token_count();
                    let old_bytes = entry.value.byte_len();
                    let kept_trivia_bytes =
                        leading_trivia_bytes(entry.value.first_token())
                            + trailing_trivia_bytes(entry.value.last_token());
                    let mut budget = BuildBudget::for_document(
                        doc_tokens.saturating_sub(old_tokens),
                        doc_bytes
                            .saturating_sub(old_bytes)
                            .saturating_add(kept_trivia_bytes),
                    );
                    let entry_indent = entry_line_indent(&entry.key)
                        .map(|s| clamp_synthetic_indent(&s).to_owned())
                        .unwrap_or_else(|| {
                            clamp_synthetic_indent(&format!("{parent_indent}{indent_unit}"))
                                .to_owned()
                        });
                    replace_value_preserving_trivia(
                        &mut entry.value,
                        value,
                        &entry_indent,
                        &indent_unit,
                        nl,
                        base_depth,
                        &mut budget,
                    )?;
                } else {
                    let mut budget = BuildBudget::for_document(doc_tokens, doc_bytes);
                    insert_map_entry(
                        map,
                        key,
                        value,
                        &parent_indent,
                        &indent_unit,
                        nl,
                        doc_multiline,
                        base_depth,
                        &mut budget,
                    )?;
                }
                Ok(())
            }
            HsonPathSegment::Index(index) => {
                let seq = parent.as_seq_mut().ok_or_else(|| {
                    PatchError::WrongContainerKind(format!(
                        "cannot index `{index}` on non-sequence value"
                    ))
                })?;
                let len = seq.elements.len();
                let el = seq
                    .elements
                    .get_mut(index)
                    .ok_or(PatchError::IndexOutOfBounds { index, len })?;
                let old_tokens = el.value.syntax_token_count();
                let old_bytes = el.value.byte_len();
                let kept_trivia_bytes =
                    leading_trivia_bytes(el.value.first_token())
                        + trailing_trivia_bytes(el.value.last_token());
                let mut budget = BuildBudget::for_document(
                    doc_tokens.saturating_sub(old_tokens),
                    doc_bytes
                        .saturating_sub(old_bytes)
                        .saturating_add(kept_trivia_bytes),
                );
                let el_indent = entry_line_indent(el.value.first_token())
                    .map(|s| clamp_synthetic_indent(&s).to_owned())
                    .unwrap_or_else(|| {
                        clamp_synthetic_indent(&format!("{parent_indent}{indent_unit}")).to_owned()
                    });
                replace_value_preserving_trivia(
                    &mut el.value,
                    value,
                    &el_indent,
                    &indent_unit,
                    nl,
                    base_depth,
                    &mut budget,
                )
            }
        }
    }

    /// Convenience wrapper over [`Self::set`] for field-only paths (e.g. `&["rendering", "hdr"]`).
    pub fn set_field(&mut self, fields: &[&str], value: HsonValue) -> Result<(), PatchError> {
        let path: Vec<HsonPathSegment<'_>> = fields.iter().copied().map(HsonPathSegment::Field).collect();
        self.set(&path, value)
    }

    /// Insert a new field `key: value` into the map at `parent_path`.
    ///
    /// Fails with [`PatchError::KeyAlreadyExists`] if `key` is already present.
    pub fn insert(
        &mut self,
        parent_path: &[HsonPathSegment<'_>],
        key: &str,
        value: HsonValue,
    ) -> Result<(), PatchError> {
        let value_guard = IterativeHsonDrop(value);
        let value = &value_guard.0;
        let parent_indent = self.compute_container_indent(parent_path);
        let nl = self.line_ending;
        let indent_unit = self.indent_unit.clone();
        let doc_multiline = self.document_multiline;
        let base_depth = parent_path.len() + 1;
        let mut budget = BuildBudget::for_document(
            self.doc.syntax_token_count(),
            self.doc.byte_len(),
        );

        let parent = resolve_value_mut(&mut self.doc.root, parent_path)?;
        let map = parent.as_map_mut().ok_or_else(|| {
            PatchError::WrongContainerKind(format!("cannot insert field `{key}` into non-map value"))
        })?;
        if map.contains_key(key) {
            return Err(PatchError::KeyAlreadyExists(key.to_owned()));
        }
        insert_map_entry(
            map,
            key,
            value,
            &parent_indent,
            &indent_unit,
            nl,
            doc_multiline,
            base_depth,
            &mut budget,
        )
    }

    /// Ensure every map along `path` exists, creating empty `.{}` maps for missing keys.
    ///
    /// Supports traversing through existing lists/tuples when followed by an [`HsonPathSegment::Index`]
    /// segment (P2-05), enforces the HSON nesting depth limit (P0-04), and executes atomically
    /// without leaving partial containers behind on failure (R2-P1-10).
    pub fn ensure_map(&mut self, path: &[HsonPathSegment<'_>]) -> Result<(), PatchError> {
        if path.len() >= crate::limits::MAX_SYNTAX_DEPTH {
            return Err(PatchError::InvalidValue(
                "nesting exceeds depth budget".into(),
            ));
        }

        // Phase 1: Validate all existing segments and find the first missing key without mutating.
        let mut first_missing: Option<usize> = None;
        for depth in 0..path.len() {
            let prefix = &path[..depth];
            let seg = path[depth];
            let next_expects_seq = matches!(path.get(depth + 1), Some(HsonPathSegment::Index(_)));
            match seg {
                HsonPathSegment::Field(key) => {
                    let parent = self
                        .doc
                        .lookup(prefix)
                        .ok_or_else(|| PatchError::MissingContainer(key.to_owned()))?;
                    let Some(map) = parent.as_map() else {
                        return Err(PatchError::WrongContainerKind(format!(
                            "cannot access field `{key}` on non-map value"
                        )));
                    };
                    let existing = map.get(key).map(|entry| &entry.value);
                    if next_expects_seq {
                        match existing {
                            None => return Err(PatchError::MissingContainer(key.to_owned())),
                            Some(val) if val.as_seq().is_some() => {}
                            Some(_) => {
                                return Err(PatchError::WrongContainerKind(format!(
                                    "field `{key}` is not a sequence"
                                )));
                            }
                        }
                    } else {
                        match existing {
                            None => {
                                first_missing = Some(depth);
                                break;
                            }
                            Some(val) if val.as_map().is_some() => {}
                            Some(_) => {
                                return Err(PatchError::WrongContainerKind(format!(
                                    "field `{key}` already exists and is not a map"
                                )));
                            }
                        }
                    }
                }
                HsonPathSegment::Index(idx) => {
                    let parent_seq = self
                        .doc
                        .lookup(prefix)
                        .and_then(CstValue::as_seq)
                        .ok_or_else(|| {
                            PatchError::WrongContainerKind(format!(
                                "expected sequence while traversing index `{idx}`"
                            ))
                        })?;
                    let len = parent_seq.elements.len();
                    let el = parent_seq
                        .elements
                        .get(idx)
                        .ok_or(PatchError::IndexOutOfBounds { index: idx, len })?;
                    if next_expects_seq {
                        if el.value.as_seq().is_none() {
                            return Err(PatchError::WrongContainerKind(format!(
                                "index `{idx}` does not point to a sequence"
                            )));
                        }
                    } else if el.value.as_map().is_none() {
                        return Err(PatchError::WrongContainerKind(format!(
                            "index `{idx}` does not point to a map"
                        )));
                    }
                }
            }
        }

        let Some(start) = first_missing else {
            return Ok(());
        };

        // Verify all remaining segments after `start` are map fields (no index can traverse a newly created empty map).
        for depth in start..path.len() {
            match path[depth] {
                HsonPathSegment::Field(key) => {
                    if matches!(path.get(depth + 1), Some(HsonPathSegment::Index(_))) {
                        return Err(PatchError::MissingContainer(key.to_owned()));
                    }
                }
                HsonPathSegment::Index(idx) => {
                    return Err(PatchError::WrongContainerKind(format!(
                        "expected sequence while traversing index `{idx}`"
                    )));
                }
            }
        }

        // Phase 2: Build the nested empty-map chain and insert it in one atomic operation.
        let HsonPathSegment::Field(first_key) = path[start] else {
            unreachable!("first_missing is always a Field segment");
        };
        let mut nested = HsonValue::Map(Default::default());
        for seg in path[start + 1..].iter().rev() {
            let HsonPathSegment::Field(key) = *seg else {
                unreachable!("validated all trailing segments are fields");
            };
            let mut m = crate::hson::HsonMap::new();
            m.insert(key.to_owned(), nested);
            nested = HsonValue::Map(m);
        }
        self.insert(&path[..start], first_key, nested)
    }

    /// Remove a field from a map or an element from a sequence at `path`.
    ///
    /// Returns `Ok(true)` if removed, or `Ok(false)` if the leaf map field did not exist.
    /// Any standalone comments preceding the removed entry are preserved in place.
    pub fn remove(&mut self, path: &[HsonPathSegment<'_>]) -> Result<bool, PatchError> {
        let Some((last, parent_path)) = path.split_last() else {
            return Err(PatchError::EmptyPath);
        };
        let parent = resolve_value_mut(&mut self.doc.root, parent_path)?;
        match *last {
            HsonPathSegment::Field(key) => {
                let map = parent.as_map_mut().ok_or_else(|| {
                    PatchError::WrongContainerKind(format!(
                        "cannot remove field `{key}` from non-map value"
                    ))
                })?;
                Ok(remove_map_entry(map, key))
            }
            HsonPathSegment::Index(index) => {
                let seq = parent.as_seq_mut().ok_or_else(|| {
                    PatchError::WrongContainerKind(format!(
                        "cannot remove index `{index}` from non-sequence value"
                    ))
                })?;
                let len = seq.elements.len();
                if index >= len {
                    return Err(PatchError::IndexOutOfBounds { index, len });
                }
                remove_seq_element(seq, index);
                Ok(true)
            }
        }
    }

    /// Convenience wrapper over [`Self::remove`] for field-only paths.
    pub fn remove_field(&mut self, fields: &[&str]) -> Result<bool, PatchError> {
        let path: Vec<HsonPathSegment<'_>> = fields.iter().copied().map(HsonPathSegment::Field).collect();
        self.remove(&path)
    }

    /// Rename a map field key in place without disturbing its position, value, or comments.
    pub fn rename_key(
        &mut self,
        parent_path: &[HsonPathSegment<'_>],
        old_key: &str,
        new_key: &str,
    ) -> Result<(), PatchError> {
        let doc_bytes = self.doc.byte_len();
        let parent = resolve_value_mut(&mut self.doc.root, parent_path)?;
        let map = parent.as_map_mut().ok_or_else(|| {
            PatchError::WrongContainerKind(format!(
                "cannot rename field `{old_key}` on non-map value"
            ))
        })?;
        if !map.contains_key(old_key) {
            return Err(PatchError::KeyNotFound(old_key.to_owned()));
        }
        if old_key == new_key {
            return Ok(());
        }
        if map.contains_key(new_key) {
            return Err(PatchError::KeyAlreadyExists(new_key.to_owned()));
        }
        let entry = map
            .get_mut(old_key)
            .ok_or_else(|| PatchError::KeyNotFound(old_key.to_owned()))?;
        let new_key_len = formatted_key_len(new_key, Some(entry.key_style));
        let projected_bytes = doc_bytes
            .saturating_sub(entry.key.text.len())
            .saturating_add(new_key_len);
        if projected_bytes > crate::limits::MAX_SOURCE_BYTES {
            return Err(PatchError::InvalidValue(
                "document exceeds byte budget".into(),
            ));
        }
        let (new_text, new_style, new_kind) = format_key_token(new_key, Some(entry.key_style));
        entry.key.text = new_text;
        entry.key.kind = new_kind;
        entry.key_style = new_style;
        entry.decoded_key = new_key.to_owned();
        Ok(())
    }

    fn compute_container_indent(&self, path: &[HsonPathSegment<'_>]) -> String {
        if path.is_empty() {
            return entry_line_indent(self.doc.root.first_token()).unwrap_or_default();
        }
        let mut current = &self.doc.root;
        let mut last_indent = entry_line_indent(current.first_token()).unwrap_or_default();
        for step in path {
            match step {
                HsonPathSegment::Field(key) => {
                    if let Some(entry) = current.as_map().and_then(|m| m.get(key)) {
                        if let Some(ind) = entry_line_indent(&entry.key) {
                            last_indent = ind;
                        }
                        current = &entry.value;
                    } else {
                        break;
                    }
                }
                HsonPathSegment::Index(idx) => {
                    if let Some(el) = current.as_seq().and_then(|s| s.elements.get(*idx)) {
                        if let Some(ind) = entry_line_indent(el.value.first_token()) {
                            last_indent = ind;
                        }
                        current = &el.value;
                    } else {
                        break;
                    }
                }
            }
        }
        last_indent
    }
}

fn resolve_value_mut<'a>(
    root: &'a mut CstValue,
    path: &[HsonPathSegment<'_>],
) -> Result<&'a mut CstValue, PatchError> {
    let mut current = root;
    for step in path {
        match *step {
            HsonPathSegment::Field(key) => {
                let map = current.as_map_mut().ok_or_else(|| {
                    PatchError::WrongContainerKind(format!(
                        "expected map while traversing field `{key}`"
                    ))
                })?;
                current = &mut map
                    .get_mut(key)
                    .ok_or_else(|| PatchError::MissingContainer(key.to_owned()))?
                    .value;
            }
            HsonPathSegment::Index(index) => {
                let seq = current.as_seq_mut().ok_or_else(|| {
                    PatchError::WrongContainerKind(format!(
                        "expected sequence while traversing index `{index}`"
                    ))
                })?;
                let len = seq.elements.len();
                current = &mut seq
                    .elements
                    .get_mut(index)
                    .ok_or(PatchError::IndexOutOfBounds { index, len })?
                    .value;
            }
        }
    }
    Ok(current)
}

fn leading_trivia_bytes(token: &CstToken) -> usize {
    token.leading_trivia.iter().map(|p| p.text.len()).sum()
}

fn trailing_trivia_bytes(token: &CstToken) -> usize {
    token.trailing_trivia.iter().map(|p| p.text.len()).sum()
}

#[allow(clippy::too_many_arguments)]
fn replace_value_preserving_trivia(
    target: &mut CstValue,
    new_value: &HsonValue,
    indent: &str,
    indent_unit: &str,
    nl: &str,
    depth: usize,
    budget: &mut BuildBudget,
) -> Result<(), PatchError> {
    budget.check_depth(depth)?;

    // No-op on semantically identical replacements so internal comments and spellings survive (P1-11).
    if hson_values_exact_equal(&target.to_value(), new_value) {
        return Ok(());
    }

    // Pre-validate the full replacement tree against validity, depth, token, and byte budgets
    // before cloning or mutating any existing CST subtree (R2-P1-10).
    let mut pre_tokens = budget.tokens_left;
    let mut pre_bytes = budget.bytes_left;
    prevalidate_hson_value(
        new_value,
        depth,
        budget.max_depth,
        &mut pre_tokens,
        &mut pre_bytes,
    )?;

    // Stage composite in-place patching on a clone so any error rolls back atomically (R2-P1-10).
    let is_composite_in_place = matches!(
        (&*target, new_value),
        (CstValue::List(seq) | CstValue::Tuple(seq), HsonValue::Array(items))
            if seq.elements.len() == items.len()
    ) || matches!(
        (&*target, new_value),
        (
            CstValue::Enum(enum_node),
            HsonValue::Enum {
                type_name,
                variant,
                payload,
            },
        ) if enum_node.qualifier.as_ref().map(|t| t.text.as_str()) == type_name.as_deref()
            && enum_node.variant.text == *variant
            && enum_node
                .payload
                .as_ref()
                .map_or(0, |seq| seq.elements.len())
                == payload.len()
    ) || matches!(
        (&*target, new_value),
        (CstValue::Map(map), HsonValue::Map(new_map))
            if map.entries.len() == new_map.len()
                && map
                    .entries
                    .iter()
                    .map(|e| e.decoded_key.as_str())
                    .eq(new_map.keys().map(String::as_str))
    );

    if is_composite_in_place {
        let mut staged = target.clone();
        replace_value_preserving_trivia_inner(
            &mut staged,
            new_value,
            indent,
            indent_unit,
            nl,
            depth,
            budget,
        )?;
        *target = staged;
        return Ok(());
    }

    replace_value_preserving_trivia_inner(target, new_value, indent, indent_unit, nl, depth, budget)
}

#[allow(clippy::too_many_arguments)]
fn replace_value_preserving_trivia_inner(
    target: &mut CstValue,
    new_value: &HsonValue,
    indent: &str,
    indent_unit: &str,
    nl: &str,
    depth: usize,
    budget: &mut BuildBudget,
) -> Result<(), PatchError> {
    budget.check_depth(depth)?;

    // No-op on semantically identical replacements so internal comments and spellings survive (P1-11).
    if hson_values_exact_equal(&target.to_value(), new_value) {
        budget.charge_tokens(target.syntax_token_count())?;
        budget.charge_bytes(
            target
                .byte_len()
                .saturating_sub(leading_trivia_bytes(target.first_token()))
                .saturating_sub(trailing_trivia_bytes(target.last_token())),
        )?;
        return Ok(());
    }

    // Recursively patch compatible composite containers in place to preserve internal trivia.
    match (target, new_value) {
        (CstValue::List(seq) | CstValue::Tuple(seq), HsonValue::Array(items))
            if seq.elements.len() == items.len() =>
        {
            // Charge container's own delimiters and commas (elements charge themselves).
            let comma_count = seq.elements.iter().filter(|el| el.comma.is_some()).count();
            let overhead_bytes = seq.open.text.len()
                + trailing_trivia_bytes(&seq.open)
                + leading_trivia_bytes(&seq.close)
                + seq.close.text.len()
                + seq
                    .elements
                    .iter()
                    .map(|el| {
                        leading_trivia_bytes(el.value.first_token())
                            + trailing_trivia_bytes(el.value.last_token())
                            + el.comma.as_ref().map_or(0, CstToken::byte_len)
                    })
                    .sum::<usize>();
            budget.charge_tokens(2 + comma_count)?;
            budget.charge_bytes(overhead_bytes)?;
            for (el, item) in seq.elements.iter_mut().zip(items.iter()) {
                let el_indent = entry_line_indent(el.value.first_token())
                    .map(|s| clamp_synthetic_indent(&s).to_owned())
                    .unwrap_or_else(|| indent.to_owned());
                replace_value_preserving_trivia_inner(
                    &mut el.value,
                    item,
                    &el_indent,
                    indent_unit,
                    nl,
                    depth + 1,
                    budget,
                )?;
            }
            return Ok(());
        }
        (
            CstValue::Enum(enum_node),
            HsonValue::Enum {
                type_name,
                variant,
                payload,
            },
        ) if enum_node.qualifier.as_ref().map(|t| t.text.as_str()) == type_name.as_deref()
            && enum_node.variant.text == *variant
            && enum_node
                .payload
                .as_ref()
                .map_or(0, |seq| seq.elements.len())
                == payload.len() =>
        {
            let mut overhead_tokens = 2 + usize::from(enum_node.qualifier.is_some());
            let mut overhead_bytes = enum_node
                .qualifier
                .as_ref()
                .map_or(0, |q| q.text.len() + trailing_trivia_bytes(q))
                + if enum_node.qualifier.is_some() {
                    enum_node.dot.byte_len()
                } else {
                    enum_node.dot.text.len() + trailing_trivia_bytes(&enum_node.dot)
                }
                + leading_trivia_bytes(&enum_node.variant)
                + enum_node.variant.text.len();
            if let Some(seq) = &enum_node.payload {
                overhead_tokens +=
                    2 + seq.elements.iter().filter(|el| el.comma.is_some()).count();
                overhead_bytes += trailing_trivia_bytes(&enum_node.variant)
                    + seq.open.byte_len()
                    + leading_trivia_bytes(&seq.close)
                    + seq.close.text.len()
                    + seq
                        .elements
                        .iter()
                        .map(|el| {
                            leading_trivia_bytes(el.value.first_token())
                                + trailing_trivia_bytes(el.value.last_token())
                                + el.comma.as_ref().map_or(0, CstToken::byte_len)
                        })
                        .sum::<usize>();
            }
            budget.charge_tokens(overhead_tokens)?;
            budget.charge_bytes(overhead_bytes)?;
            if let Some(seq) = &mut enum_node.payload {
                for (el, item) in seq.elements.iter_mut().zip(payload.iter()) {
                    let el_indent = entry_line_indent(el.value.first_token())
                        .map(|s| clamp_synthetic_indent(&s).to_owned())
                        .unwrap_or_else(|| indent.to_owned());
                    replace_value_preserving_trivia_inner(
                        &mut el.value,
                        item,
                        &el_indent,
                        indent_unit,
                        nl,
                        depth + 1,
                        budget,
                    )?;
                }
            }
            return Ok(());
        }
        (CstValue::Map(map), HsonValue::Map(new_map))
            if map.entries.len() == new_map.len()
                && map
                    .entries
                    .iter()
                    .map(|e| e.decoded_key.as_str())
                    .eq(new_map.keys().map(String::as_str)) =>
        {
            let overhead_tokens = 3
                + map
                    .entries
                    .iter()
                    .map(|e| 2 + usize::from(e.comma.is_some()))
                    .sum::<usize>();
            let overhead_bytes = map.dot.text.len()
                + trailing_trivia_bytes(&map.dot)
                + map.open_brace.byte_len()
                + leading_trivia_bytes(&map.close_brace)
                + map.close_brace.text.len()
                + map
                    .entries
                    .iter()
                    .map(|e| {
                        e.key.byte_len()
                            + e.colon.byte_len()
                            + leading_trivia_bytes(e.value.first_token())
                            + trailing_trivia_bytes(e.value.last_token())
                            + e.comma.as_ref().map_or(0, CstToken::byte_len)
                    })
                    .sum::<usize>();
            budget.charge_tokens(overhead_tokens)?;
            budget.charge_bytes(overhead_bytes)?;
            for (entry, (_, item)) in map.entries.iter_mut().zip(new_map.iter()) {
                let entry_indent = entry_line_indent(&entry.key)
                    .map(|s| clamp_synthetic_indent(&s).to_owned())
                    .unwrap_or_else(|| {
                        clamp_synthetic_indent(&format!("{indent}{indent_unit}")).to_owned()
                    });
                replace_value_preserving_trivia_inner(
                    &mut entry.value,
                    item,
                    &entry_indent,
                    indent_unit,
                    nl,
                    depth + 1,
                    budget,
                )?;
            }
            return Ok(());
        }
        (target, _) => {
            let prefer_tuple = matches!(target, CstValue::Tuple(_));
            let prefer_string_style = match target {
                CstValue::String { style, .. } => Some(*style),
                _ => None,
            };

            let mut replacement = build_cst_value(
                new_value,
                indent,
                indent_unit,
                nl,
                prefer_tuple,
                prefer_string_style,
                depth,
                budget,
            )?;

            let old_leading = std::mem::take(&mut target.first_token_mut().leading_trivia);
            let old_trailing = std::mem::take(&mut target.last_token_mut().trailing_trivia);

            if !old_leading.is_empty() {
                let mut combined = old_leading;
                combined.extend(std::mem::take(
                    &mut replacement.first_token_mut().leading_trivia,
                ));
                replacement.first_token_mut().leading_trivia = combined;
            }
            if !old_trailing.is_empty() {
                replacement
                    .last_token_mut()
                    .trailing_trivia
                    .extend(old_trailing);
            }

            *target = replacement;
            Ok(())
        }
    }
}

/// Splits trailing trivia into `(owned_prefix_through_last_comment, closing_whitespace_tail)`
/// so inline insertion keeps comments attached to the preceding field (P1-12).
fn split_owned_comments_and_closing_ws(
    trailing: Vec<TriviaPiece>,
) -> (Vec<TriviaPiece>, Vec<TriviaPiece>) {
    match trailing.iter().rposition(TriviaPiece::is_comment) {
        Some(last_comment_idx) => {
            let split_at = last_comment_idx + 1;
            let mut owned = trailing;
            let tail = owned.split_off(split_at);
            (owned, tail)
        }
        None => (Vec::new(), trailing),
    }
}

#[allow(clippy::too_many_arguments)]
fn insert_map_entry(
    map: &mut CstMap,
    key: &str,
    value: &HsonValue,
    parent_indent: &str,
    indent_unit: &str,
    nl: &str,
    doc_multiline: bool,
    depth: usize,
    budget: &mut BuildBudget,
) -> Result<(), PatchError> {
    let multiline = map.is_multiline() || (map.entries.is_empty() && doc_multiline);
    let safe_parent_indent = clamp_synthetic_indent(parent_indent);
    let entry_indent = detect_map_entry_indent(map)
        .map(|s| clamp_synthetic_indent(&s).to_owned())
        .unwrap_or_else(|| {
            clamp_synthetic_indent(&format!("{safe_parent_indent}{indent_unit}")).to_owned()
        });

    let key_len = formatted_key_len(key, None);
    // Account for key, `:`, optional separator comma on previous entry, and optional trailing comma.
    let extra_tokens = if multiline {
        let prev_comma = usize::from(
            map.entries
                .last()
                .is_some_and(|e| e.comma.is_none() && (map.entries.len() == 1 || map.entries.iter().any(|x| x.comma.is_some()))),
        );
        let trailing_comma = usize::from(map.entries.is_empty() || map.entries.iter().any(|e| e.comma.is_some()));
        2 + prev_comma + trailing_comma
    } else {
        let prev_comma = usize::from(map.entries.last().is_some_and(|e| e.comma.is_none()));
        2 + prev_comma
    };
    let wrapper_bytes = if multiline {
        let open_nl = usize::from(map.entries.is_empty() && !map.open_brace.ends_with_newline()) * nl.len();
        let close_indent = if map.entries.is_empty() && map.close_brace.leading_trivia.is_empty() {
            safe_parent_indent.len()
        } else {
            0
        };
        let prev_extra = if map.entries.is_empty() {
            0
        } else {
            1 + nl.len()
        };
        open_nl + close_indent + prev_extra + entry_indent.len() + key_len + 3 + nl.len()
    } else {
        key_len + 6
    };
    budget.charge_tokens(extra_tokens)?;
    budget.charge_bytes(wrapper_bytes)?;
    let (key_text, key_style, key_kind) = format_key_token(key, None);
    let mut key_tok = CstToken::synthetic(key_kind, key_text);
    let mut colon_tok = CstToken::synthetic(CstTokenKind::Colon, ":");
    colon_tok.trailing_trivia.push(TriviaPiece::whitespace(" "));

    let cst_value = build_cst_value(
        value,
        &entry_indent,
        indent_unit,
        nl,
        false,
        None,
        depth,
        budget,
    )?;

    if !multiline {
        // Inline map: `.{}`, `.{ a: 1 }`, `.{ a: 1, b: 2 }`
        if map.entries.is_empty() {
            let had_inner_space = map
                .open_brace
                .trailing_trivia
                .iter()
                .any(|p| p.kind == TriviaKind::Whitespace);
            let had_comment = map.open_brace.has_trailing_comment()
                || map.close_brace.has_leading_comment();
            if !had_comment {
                map.open_brace.trailing_trivia = vec![TriviaPiece::whitespace(" ")];
            } else if !had_inner_space {
                map.open_brace
                    .trailing_trivia
                    .push(TriviaPiece::whitespace(" "));
            }
            let mut value_node = cst_value;
            value_node
                .last_token_mut()
                .trailing_trivia
                .push(TriviaPiece::whitespace(" "));
            map.entries.push(CstMapEntry {
                key: key_tok,
                key_style,
                decoded_key: key.to_owned(),
                colon: colon_tok,
                value: value_node,
                comma: None,
            });
        } else {
            let trailing_space = {
                if let Some(last) = map.entries.last_mut() {
                    if let Some(comma) = &mut last.comma {
                        let prev_trailing = std::mem::take(&mut comma.trailing_trivia);
                        let (owned, closing_ws) =
                            split_owned_comments_and_closing_ws(prev_trailing);
                        comma.trailing_trivia = owned;
                        comma.trailing_trivia.push(TriviaPiece::whitespace(" "));
                        closing_ws
                    } else {
                        let prev_trailing =
                            std::mem::take(&mut last.value.last_token_mut().trailing_trivia);
                        let (owned, closing_ws) =
                            split_owned_comments_and_closing_ws(prev_trailing);
                        last.value.last_token_mut().trailing_trivia = owned;
                        let mut comma = CstToken::synthetic(CstTokenKind::Comma, ",");
                        comma.trailing_trivia.push(TriviaPiece::whitespace(" "));
                        last.comma = Some(comma);
                        closing_ws
                    }
                } else {
                    Vec::new()
                }
            };
            let mut value_node = cst_value;
            if trailing_space.is_empty() {
                value_node
                    .last_token_mut()
                    .trailing_trivia
                    .push(TriviaPiece::whitespace(" "));
            } else {
                value_node
                    .last_token_mut()
                    .trailing_trivia
                    .extend(trailing_space);
            }
            map.entries.push(CstMapEntry {
                key: key_tok,
                key_style,
                decoded_key: key.to_owned(),
                colon: colon_tok,
                value: value_node,
                comma: None,
            });
        }
        return Ok(());
    }

    // Multiline map insertion
    if map.entries.is_empty() {
        if !map.open_brace.ends_with_newline() {
            map.open_brace
                .trailing_trivia
                .push(TriviaPiece::newline(nl));
        }
        if map.close_brace.leading_trivia.is_empty() && !safe_parent_indent.is_empty() {
            map.close_brace
                .leading_trivia
                .push(TriviaPiece::whitespace(safe_parent_indent));
        }
    } else {
        let uses_commas = map.entries.len() == 1 || map.entries.iter().any(|e| e.comma.is_some());
        if let Some(last) = map.entries.last_mut() {
            if last.comma.is_none() && uses_commas {
                let mut prev_trailing =
                    std::mem::take(&mut last.value.last_token_mut().trailing_trivia);
                if !prev_trailing
                    .last()
                    .is_some_and(|p| p.kind == TriviaKind::Newline)
                {
                    prev_trailing.push(TriviaPiece::newline(nl));
                }
                let mut comma = CstToken::synthetic(CstTokenKind::Comma, ",");
                comma.trailing_trivia = prev_trailing;
                last.comma = Some(comma);
            } else if let Some(comma) = &mut last.comma {
                if !comma.ends_with_newline() {
                    comma.trailing_trivia.push(TriviaPiece::newline(nl));
                }
            } else if !last.value.last_token().ends_with_newline() {
                last.value
                    .last_token_mut()
                    .trailing_trivia
                    .push(TriviaPiece::newline(nl));
            }
        }
    }

    if !entry_indent.is_empty() {
        key_tok
            .leading_trivia
            .push(TriviaPiece::whitespace(&entry_indent));
    }

    let use_trailing_comma = map.entries.is_empty()
        || map.entries.iter().any(|e| e.comma.is_some());
    let mut value_node = cst_value;
    let comma = if use_trailing_comma {
        let mut comma = CstToken::synthetic(CstTokenKind::Comma, ",");
        comma.trailing_trivia.push(TriviaPiece::newline(nl));
        Some(comma)
    } else {
        value_node
            .last_token_mut()
            .trailing_trivia
            .push(TriviaPiece::newline(nl));
        None
    };

    map.entries.push(CstMapEntry {
        key: key_tok,
        key_style,
        decoded_key: key.to_owned(),
        colon: colon_tok,
        value: value_node,
        comma,
    });
    Ok(())
}

fn remove_map_entry(map: &mut CstMap, key: &str) -> bool {
    let Some(idx) = map.entries.iter().position(|e| e.decoded_key == key) else {
        return false;
    };
    let was_multiline = map.is_multiline();
    let removed = map.entries.remove(idx);

    // Preserve any standalone comments that preceded the removed entry!
    let preserved_comments = extract_preceding_comments(removed.key.leading_trivia);
    if !preserved_comments.is_empty() {
        let target_leading = if let Some(next_entry) = map.entries.get_mut(idx) {
            &mut next_entry.key.leading_trivia
        } else {
            &mut map.close_brace.leading_trivia
        };
        let mut combined = preserved_comments;
        combined.extend(std::mem::take(target_leading));
        *target_leading = combined;
    }

    if !was_multiline {
        if map.entries.is_empty() {
            if !map.open_brace.has_trailing_comment() {
                map.open_brace.trailing_trivia.clear();
            }
        } else if idx == map.entries.len()
            && let Some(new_last) = map.entries.last_mut()
        {
            // Removed the last entry in an inline map: clean up the new last entry's separator comma
            // while preserving any comments attached before or after that comma (R2-P1-11).
            if let Some(comma) = new_last.comma.take() {
                let has_leading = comma.has_leading_comment();
                let has_trailing = comma.has_trailing_comment();
                if has_leading {
                    new_last
                        .value
                        .last_token_mut()
                        .trailing_trivia
                        .extend(comma.leading_trivia);
                }
                if has_trailing {
                    new_last
                        .value
                        .last_token_mut()
                        .trailing_trivia
                        .extend(comma.trailing_trivia);
                }
                if !has_leading && !has_trailing {
                    new_last
                        .value
                        .last_token_mut()
                        .trailing_trivia
                        .push(TriviaPiece::whitespace(" "));
                }
            }
        }
    }

    true
}

fn remove_seq_element(seq: &mut CstSeq, index: usize) {
    let was_multiline = seq.is_multiline();
    let removed = seq.elements.remove(index);

    let preserved_comments = extract_preceding_comments(removed.value.first_token().leading_trivia.clone());
    if !preserved_comments.is_empty() {
        let target_leading = if let Some(next_el) = seq.elements.get_mut(index) {
            &mut next_el.value.first_token_mut().leading_trivia
        } else {
            &mut seq.close.leading_trivia
        };
        let mut combined = preserved_comments;
        combined.extend(std::mem::take(target_leading));
        *target_leading = combined;
    }

    // Tuple invariant: a 1-element tuple MUST have a trailing comma `(value,)`!
    if seq.style == HsonSeqStyle::Tuple && seq.elements.len() == 1 {
        let only = &mut seq.elements[0];
        if let Some(comma) = &mut only.comma {
            if !was_multiline && !comma.has_trailing_comment() {
                comma.trailing_trivia.clear();
            }
        } else {
            let prev_trailing = std::mem::take(&mut only.value.last_token_mut().trailing_trivia);
            let mut comma = CstToken::synthetic(CstTokenKind::Comma, ",");
            if was_multiline || prev_trailing.iter().any(TriviaPiece::is_comment) {
                comma.trailing_trivia = prev_trailing;
            }
            only.comma = Some(comma);
        }
        return;
    }

    if !was_multiline {
        if seq.elements.is_empty() {
            if !seq.open.has_trailing_comment() {
                seq.open.trailing_trivia.clear();
            }
        } else if index == seq.elements.len()
            && let Some(new_last) = seq.elements.last_mut()
            && let Some(comma) = new_last.comma.take()
        {
            let has_leading = comma.has_leading_comment();
            let has_trailing = comma.has_trailing_comment();
            if has_leading {
                new_last
                    .value
                    .last_token_mut()
                    .trailing_trivia
                    .extend(comma.leading_trivia);
            }
            if has_trailing {
                new_last
                    .value
                    .last_token_mut()
                    .trailing_trivia
                    .extend(comma.trailing_trivia);
            }
        }
    }
}

/// Keeps all trivia up through the newline terminating the last comment in `leading`,
/// dropping only the removed entry's own indentation whitespace after that comment.
fn extract_preceding_comments(leading: Vec<TriviaPiece>) -> Vec<TriviaPiece> {
    let Some(last_comment_idx) = leading.iter().rposition(TriviaPiece::is_comment) else {
        return Vec::new();
    };
    let end_idx = leading[last_comment_idx + 1..]
        .iter()
        .position(|p| p.kind == TriviaKind::Newline)
        .map_or(last_comment_idx + 1, |rel| last_comment_idx + 1 + rel + 1);
    leading.into_iter().take(end_idx).collect()
}

fn entry_line_indent(token: &CstToken) -> Option<String> {
    let last_nl = token
        .leading_trivia
        .iter()
        .rposition(|p| p.kind == TriviaKind::Newline);
    let tail = match last_nl {
        Some(idx) => &token.leading_trivia[idx + 1..],
        None => &token.leading_trivia[..],
    };
    if tail.is_empty() {
        return None;
    }
    let mut indent = String::new();
    for piece in tail {
        if piece.kind == TriviaKind::Whitespace {
            indent.push_str(&piece.text);
        } else {
            return None;
        }
    }
    Some(indent)
}

fn detect_map_entry_indent(map: &CstMap) -> Option<String> {
    for entry in &map.entries {
        if let Some(indent) = entry_line_indent(&entry.key)
            && !indent.is_empty()
        {
            return Some(indent);
        }
    }
    None
}

fn detect_document_indent_unit(doc: &CstDocument) -> String {
    if let Some(map) = doc.root.as_map()
        && let Some(indent) = detect_map_entry_indent(map)
        && indent.len() <= MAX_INDENT_UNIT_BYTES
    {
        return indent;
    }
    "    ".to_owned()
}

fn is_identifier(value: &str) -> bool {
    let mut chars = value.chars();
    chars.next().is_some_and(|ch| {
        ch == '_' || unicode_xid::UnicodeXID::is_xid_start(ch)
    }) && chars.all(unicode_xid::UnicodeXID::is_xid_continue)
}

fn formatted_key_len(key: &str, preferred: Option<HsonKeyStyle>) -> usize {
    match preferred {
        Some(HsonKeyStyle::SingleQuoted) if !key.contains('\n') => escaped_single_quoted_len(key),
        Some(HsonKeyStyle::DoubleQuoted) => escaped_double_quoted_len(key),
        _ if is_identifier(key) => key.len(),
        _ => escaped_double_quoted_len(key),
    }
}

fn format_key_token(
    key: &str,
    preferred: Option<HsonKeyStyle>,
) -> (String, HsonKeyStyle, CstTokenKind) {
    match preferred {
        Some(HsonKeyStyle::SingleQuoted) if !key.contains('\n') => (
            quote_single_string(key),
            HsonKeyStyle::SingleQuoted,
            CstTokenKind::String,
        ),
        Some(HsonKeyStyle::DoubleQuoted) => (
            quote_double_string(key),
            HsonKeyStyle::DoubleQuoted,
            CstTokenKind::String,
        ),
        _ if is_identifier(key) => (key.to_owned(), HsonKeyStyle::Ident, CstTokenKind::Ident),
        _ => (
            quote_double_string(key),
            HsonKeyStyle::DoubleQuoted,
            CstTokenKind::String,
        ),
    }
}

fn quote_double_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

fn quote_single_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('\'');
    for ch in value.chars() {
        match ch {
            '\'' => out.push_str("\\'"),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out.push('\'');
    out
}

#[allow(clippy::too_many_arguments)]
fn build_cst_value(
    value: &HsonValue,
    indent: &str,
    indent_unit: &str,
    nl: &str,
    prefer_tuple: bool,
    prefer_string_style: Option<HsonStringStyle>,
    depth: usize,
    budget: &mut BuildBudget,
) -> Result<CstValue, PatchError> {
    match value {
        HsonValue::Null => {
            budget.charge_value(depth, 1, 4)?;
            Ok(CstValue::Null(CstToken::synthetic(
                CstTokenKind::Ident,
                "null",
            )))
        }
        HsonValue::Bool(flag) => {
            budget.charge_value(depth, 1, if *flag { 4 } else { 5 })?;
            Ok(CstValue::Bool {
                token: CstToken::synthetic(
                    CstTokenKind::Ident,
                    if *flag { "true" } else { "false" },
                ),
                value: *flag,
            })
        }
        HsonValue::Integer(n) => {
            if *n < 0 {
                let abs_text = n.unsigned_abs().to_string();
                budget.charge_value(depth, 2, abs_text.len() + 1)?;
                Ok(CstValue::Number {
                    minus: Some(CstToken::synthetic(CstTokenKind::Minus, "-")),
                    number: CstToken::synthetic(CstTokenKind::Number, abs_text),
                    percent: None,
                    value: CstNumberValue::Integer(*n),
                })
            } else {
                let text = n.to_string();
                budget.charge_value(depth, 1, text.len())?;
                Ok(CstValue::Number {
                    minus: None,
                    number: CstToken::synthetic(CstTokenKind::Number, text),
                    percent: None,
                    value: CstNumberValue::Integer(*n),
                })
            }
        }
        HsonValue::Unsigned(n) => {
            let text = n.to_string();
            budget.charge_value(depth, 1, text.len())?;
            Ok(CstValue::Number {
                minus: None,
                number: CstToken::synthetic(CstTokenKind::Number, text),
                percent: None,
                value: CstNumberValue::Unsigned(*n),
            })
        }
        HsonValue::Float(n) => {
            if !n.is_finite() {
                return Err(PatchError::InvalidValue(
                    "HSON numbers must be finite".into(),
                ));
            }
            let text = format_hson_float(*n);
            let tokens = if text.starts_with('-') { 2 } else { 1 };
            budget.charge_value(depth, tokens, text.len())?;
            if let Some(rest) = text.strip_prefix('-') {
                Ok(CstValue::Number {
                    minus: Some(CstToken::synthetic(CstTokenKind::Minus, "-")),
                    number: CstToken::synthetic(CstTokenKind::Number, rest),
                    percent: None,
                    value: CstNumberValue::Float(*n),
                })
            } else {
                Ok(CstValue::Number {
                    minus: None,
                    number: CstToken::synthetic(CstTokenKind::Number, text),
                    percent: None,
                    value: CstNumberValue::Float(*n),
                })
            }
        }
        HsonValue::String(s) => {
            let use_single =
                matches!(prefer_string_style, Some(HsonStringStyle::SingleQuoted))
                    && !s.contains('\n');
            let escaped_len = if use_single {
                escaped_single_quoted_len(s)
            } else {
                escaped_double_quoted_len(s)
            };
            budget.charge_value(depth, 1, escaped_len)?;
            let (text, style) = if use_single {
                (quote_single_string(s), HsonStringStyle::SingleQuoted)
            } else {
                (quote_double_string(s), HsonStringStyle::DoubleQuoted)
            };
            Ok(CstValue::String {
                token: CstToken::synthetic(CstTokenKind::String, text),
                style,
                decoded: s.clone(),
            })
        }
        HsonValue::Enum {
            type_name,
            variant,
            payload,
        } => {
            if let Some(ty) = type_name
                && !is_valid_enum_qualifier(ty)
            {
                return Err(PatchError::InvalidValue(format!(
                    "invalid or reserved enum type name `{ty}`"
                )));
            }
            if !is_identifier(variant) {
                return Err(PatchError::InvalidValue(format!(
                    "invalid enum variant `{variant}`"
                )));
            }
            let enum_tokens = 2 + usize::from(type_name.is_some())
                + if payload.is_empty() { 0 } else { 2 };
            let enum_bytes = type_name.as_ref().map_or(0, String::len)
                + 1
                + variant.len()
                + if payload.is_empty() { 0 } else { 2 };
            budget.charge_value(depth, enum_tokens, enum_bytes)?;
            let payload_seq = if payload.is_empty() {
                None
            } else {
                budget.check_children(payload.len(), depth + 1, 1, 1)?;
                let mut elements = Vec::with_capacity(payload.len());
                for (idx, item) in payload.iter().enumerate() {
                    let val = build_cst_value(
                        item,
                        indent,
                        indent_unit,
                        nl,
                        false,
                        None,
                        depth + 1,
                        budget,
                    )?;
                    let comma = if idx + 1 < payload.len() {
                        budget.charge_tokens(1)?;
                        budget.charge_bytes(2)?;
                        let mut c = CstToken::synthetic(CstTokenKind::Comma, ",");
                        c.trailing_trivia.push(TriviaPiece::whitespace(" "));
                        Some(c)
                    } else {
                        None
                    };
                    elements.push(CstElement { value: val, comma });
                }
                Some(CstSeq {
                    style: HsonSeqStyle::Tuple,
                    open: CstToken::synthetic(CstTokenKind::LParen, "("),
                    elements,
                    close: CstToken::synthetic(CstTokenKind::RParen, ")"),
                })
            };
            Ok(CstValue::Enum(Box::new(CstEnum {
                qualifier: type_name
                    .as_ref()
                    .map(|ty| CstToken::synthetic(CstTokenKind::Ident, ty)),
                dot: CstToken::synthetic(CstTokenKind::Dot, "."),
                variant: CstToken::synthetic(CstTokenKind::Ident, variant),
                payload: payload_seq,
            })))
        }
        HsonValue::Array(items) => {
            budget.charge_value(depth, 2, 2)?;
            budget.check_children(items.len(), depth + 1, 1, 1)?;
            let (style, open_kind, open_text, close_kind, close_text) = if prefer_tuple {
                (
                    HsonSeqStyle::Tuple,
                    CstTokenKind::LParen,
                    "(",
                    CstTokenKind::RParen,
                    ")",
                )
            } else {
                (
                    HsonSeqStyle::List,
                    CstTokenKind::LBracket,
                    "[",
                    CstTokenKind::RBracket,
                    "]",
                )
            };
            let mut elements = Vec::with_capacity(items.len());
            for (idx, item) in items.iter().enumerate() {
                let val = build_cst_value(
                    item,
                    indent,
                    indent_unit,
                    nl,
                    false,
                    None,
                    depth + 1,
                    budget,
                )?;
                let need_comma =
                    idx + 1 < items.len() || (prefer_tuple && items.len() == 1);
                let comma = if need_comma {
                    budget.charge_tokens(1)?;
                    let comma_bytes = if idx + 1 < items.len() { 2 } else { 1 };
                    budget.charge_bytes(comma_bytes)?;
                    let mut c = CstToken::synthetic(CstTokenKind::Comma, ",");
                    if idx + 1 < items.len() {
                        c.trailing_trivia.push(TriviaPiece::whitespace(" "));
                    }
                    Some(c)
                } else {
                    None
                };
                elements.push(CstElement { value: val, comma });
            }
            let seq = CstSeq {
                style,
                open: CstToken::synthetic(open_kind, open_text),
                elements,
                close: CstToken::synthetic(close_kind, close_text),
            };
            Ok(if prefer_tuple {
                CstValue::Tuple(Box::new(seq))
            } else {
                CstValue::List(Box::new(seq))
            })
        }
        HsonValue::Map(entries_map) => {
            budget.charge_value(depth, 3, 3)?;
            budget.check_children(entries_map.len(), depth + 1, 3, 4)?;
            let safe_indent = clamp_synthetic_indent(indent);
            let dot = CstToken::synthetic(CstTokenKind::Dot, ".");
            let mut open_brace = CstToken::synthetic(CstTokenKind::LBrace, "{");
            let mut close_brace = CstToken::synthetic(CstTokenKind::RBrace, "}");
            let mut entries = Vec::with_capacity(entries_map.len());
            if !entries_map.is_empty() {
                budget.charge_bytes(nl.len())?;
                open_brace.trailing_trivia.push(TriviaPiece::newline(nl));
                let child_indent_raw = format!("{safe_indent}{indent_unit}");
                let child_indent = clamp_synthetic_indent(&child_indent_raw);
                for (k, v) in entries_map {
                    let key_len = formatted_key_len(k, None);
                    budget.charge_tokens(3)?; // key, `:`, `,`
                    budget.charge_bytes(
                        child_indent.len() + key_len + 3 + nl.len(),
                    )?;
                    let (key_text, key_style, key_kind) = format_key_token(k, None);
                    let mut key_tok = CstToken::synthetic(key_kind, key_text);
                    if !child_indent.is_empty() {
                        key_tok
                            .leading_trivia
                            .push(TriviaPiece::whitespace(child_indent));
                    }
                    let mut colon_tok = CstToken::synthetic(CstTokenKind::Colon, ":");
                    colon_tok.trailing_trivia.push(TriviaPiece::whitespace(" "));
                    let val_node = build_cst_value(
                        v,
                        child_indent,
                        indent_unit,
                        nl,
                        false,
                        None,
                        depth + 1,
                        budget,
                    )?;
                    let mut comma = CstToken::synthetic(CstTokenKind::Comma, ",");
                    comma.trailing_trivia.push(TriviaPiece::newline(nl));
                    entries.push(CstMapEntry {
                        key: key_tok,
                        key_style,
                        decoded_key: k.clone(),
                        colon: colon_tok,
                        value: val_node,
                        comma: Some(comma),
                    });
                }
                if !safe_indent.is_empty() {
                    budget.charge_bytes(safe_indent.len())?;
                    close_brace
                        .leading_trivia
                        .push(TriviaPiece::whitespace(safe_indent));
                }
            }
            Ok(CstValue::Map(Box::new(CstMap {
                dot,
                open_brace,
                entries,
                close_brace,
            })))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hson;

    #[test]
    fn patcher_sets_inserts_removes_and_renames_while_preserving_comments_and_order() {
        let source = concat!(
            "// File header comment\r\n",
            ".{\r\n",
            "    // Project title\r\n",
            "    name: \"Demo\", // inline title\r\n",
            "    // Resolution (tuple style)\r\n",
            "    canvasSize: (1920, 1080),\r\n",
            "    // Color space note\r\n",
            "    blendSpace: .srgb,\r\n",
            "    rendering: .{\r\n",
            "        hdr: false, // SDR default\r\n",
            "    },\r\n",
            "    // Footer note\r\n",
            "}\r\n",
        );

        let mut patcher = HsonPatcher::parse(source).expect("parse");

        // 1. Update tuple element 0 in place
        patcher
            .set(
                &[HsonPathSegment::Field("canvasSize"), HsonPathSegment::Index(0)],
                HsonValue::Integer(2560),
            )
            .expect("set canvasSize[0]");

        // 2. Update enum field
        patcher
            .set_field(&["blendSpace"], HsonValue::unit_enum("linear"))
            .expect("set blendSpace");

        // 3. Insert into nested map
        patcher
            .insert(
                &[HsonPathSegment::Field("rendering")],
                "tonemapping",
                HsonValue::String("aces".into()),
            )
            .expect("insert tonemapping");

        // 4. Remove blendSpace while keeping its preceding comment!
        assert!(patcher.remove_field(&["blendSpace"]).expect("remove blendSpace"));
        assert!(!patcher.remove_field(&["nonExistent"]).expect("remove missing"));

        // 5. Rename `name` -> `title` preserving position & inline comment
        patcher
            .rename_key(&[], "name", "title")
            .expect("rename name");

        // 6. Insert new top-level field (must keep footer comment at bottom!)
        patcher
            .set_field(&["position"], HsonValue::qualified_enum("Position", "rel", vec![HsonValue::Integer(50), HsonValue::Integer(50)]))
            .expect("insert position");

        let out = patcher.finish();
        assert!(out.contains("// File header comment\r\n"));
        assert!(out.contains("    // Project title\r\n    title: \"Demo\", // inline title\r\n"));
        assert!(out.contains("    // Resolution (tuple style)\r\n    canvasSize: (2560, 1080),\r\n"));
        assert!(out.contains("    // Color space note\r\n"));
        assert!(!out.contains("blendSpace"));
        assert!(out.contains("        hdr: false, // SDR default\r\n        tonemapping: \"aces\",\r\n"));
        assert!(out.contains("    position: Position.rel(50, 50),\r\n    // Footer note\r\n}\r\n"));

        // Re-parse and verify semantic value & key ordering!
        let parsed = hson::parse(&out).expect("patched HSON must be valid");
        let root = parsed.as_map().expect("root map");
        let keys: Vec<&str> = root.keys().map(String::as_str).collect();
        assert_eq!(keys, vec!["title", "canvasSize", "rendering", "position"]);
        assert_eq!(
            root["position"],
            HsonValue::qualified_enum(
                "Position",
                "rel",
                vec![HsonValue::Integer(50), HsonValue::Integer(50)]
            )
        );
    }

    #[test]
    fn patcher_handles_inline_maps_empty_maps_and_singleton_tuples() {
        // Inline empty map -> insert -> insert -> remove
        let mut p = HsonPatcher::parse(".{}").unwrap();
        p.set_field(&["a"], HsonValue::Integer(1)).unwrap();
        assert_eq!(p.to_source(), ".{ a: 1 }");
        p.set_field(&["b"], HsonValue::Integer(2)).unwrap();
        assert_eq!(p.to_source(), ".{ a: 1, b: 2 }");
        p.remove_field(&["b"]).unwrap();
        assert_eq!(p.to_source(), ".{ a: 1 }");
        p.remove_field(&["a"]).unwrap();
        assert_eq!(p.to_source(), ".{}");

        // Removing element from a 2-tuple produces valid 1-tuple `(10,)`!
        let mut t = HsonPatcher::parse(".{ pair: (10, 20) }").unwrap();
        t.remove(&[HsonPathSegment::Field("pair"), HsonPathSegment::Index(1)])
            .unwrap();
        assert_eq!(t.to_source(), ".{ pair: (10,) }");
        assert_eq!(
            hson::parse(&t.to_source()).unwrap().as_map().unwrap()["pair"],
            HsonValue::Array(vec![HsonValue::Integer(10)])
        );

        // Replacing tuple preserves tuple delimiters even for 1 element
        let mut t2 = HsonPatcher::parse(".{ size: (1920, 1080) }").unwrap();
        t2.set_field(&["size"], HsonValue::Array(vec![HsonValue::Integer(1280)]))
            .unwrap();
        assert_eq!(t2.to_source(), ".{ size: (1280,) }");
        assert!(hson::parse(&t2.to_source()).is_ok());
    }

    #[test]
    fn patcher_ensure_map_creates_missing_nested_containers() {
        let mut p = HsonPatcher::parse(".{\n    name: \"Test\",\n}\n").unwrap();
        let parent = [HsonPathSegment::Field("rendering"), HsonPathSegment::Field("bloom")];
        p.ensure_map(&parent).unwrap();
        p.set(
            &[
                HsonPathSegment::Field("rendering"),
                HsonPathSegment::Field("bloom"),
                HsonPathSegment::Field("intensity"),
            ],
            HsonValue::Float(0.25),
        )
        .unwrap();
        let out = p.finish();
        let parsed = hson::parse(&out).expect("nested ensure_map output must parse");
        assert_eq!(
            parsed.as_map().unwrap()["rendering"].as_map().unwrap()["bloom"].as_map().unwrap()
                ["intensity"],
            HsonValue::Float(0.25)
        );
    }

    #[test]
    fn patcher_preserves_comma_less_and_no_trailing_comma_maps() {
        let src = ".{\n    a: 1 // keep inline\n}\n";
        let mut p = HsonPatcher::parse(src).unwrap();
        p.set_field(&["b"], HsonValue::Integer(2)).unwrap();
        let out = p.finish();
        assert_eq!(out, ".{\n    a: 1, // keep inline\n    b: 2,\n}\n");
        assert!(hson::parse(&out).is_ok());
    }

    #[test]
    fn regression_p0_04_patcher_enforces_depth_limits() {
        let mut p = HsonPatcher::parse(".{ a: 0 }").unwrap();
        let mut deep = HsonValue::Null;
        for _ in 0..256 {
            deep = HsonValue::Array(vec![deep]);
        }
        assert!(p.set_field(&["a"], deep).is_err());

        let deep_path: Vec<HsonPathSegment<'_>> =
            vec![HsonPathSegment::Field("k"); crate::limits::MAX_VALUE_DEPTH + 10];
        assert!(p.ensure_map(&deep_path).is_err());
    }

    #[test]
    fn regression_p0_05_patcher_caps_inferred_indentation() {
        let src = format!(".{{\n{}a: 0\n}}", " ".repeat(65_536));
        let mut p = HsonPatcher::parse(&src).unwrap();
        let entries = (0..1024)
            .map(|i| (format!("k{i}"), HsonValue::Null))
            .collect();
        p.set_field(&["a"], HsonValue::Map(entries)).unwrap();
        let out = p.finish();
        assert!(
            out.len() < 1_000_000,
            "indentation amplification occurred: {} bytes",
            out.len()
        );
        assert!(hson::parse(&out).is_ok());
    }

    #[test]
    fn regression_p1_08_and_p1_13_patcher_float_formatting_and_reserved_qualifiers() {
        let mut p = HsonPatcher::parse(".{ a: 0, b: 0 }").unwrap();
        p.set_field(&["a"], HsonValue::Float(1.0)).unwrap();
        p.set_field(&["b"], HsonValue::Float(1e20)).unwrap();
        let out = p.to_source();
        let parsed = hson::parse(&out).expect("patched floats must parse");
        assert_eq!(parsed.as_map().unwrap()["a"], HsonValue::Float(1.0));
        assert_eq!(parsed.as_map().unwrap()["b"], HsonValue::Float(1e20));

        assert!(
            p.set_field(&["a"], HsonValue::qualified_enum("let", "linear", vec![]))
                .is_err()
        );
    }

    #[test]
    fn regression_p1_11_set_identical_value_and_partial_composite_preserves_comments() {
        let src = ".{ size: (10, /* height */ 20), n: 1_000 }";
        let mut p = HsonPatcher::parse(src).unwrap();
        let old = p.document().lookup(&["size".into()]).unwrap().to_value();
        p.set_field(&["size"], old).unwrap();
        p.set_field(&["n"], HsonValue::Integer(1000)).unwrap();
        assert_eq!(p.to_source(), src);

        // Changing only element 1 still preserves `/* height */`!
        p.set_field(
            &["size"],
            HsonValue::Array(vec![HsonValue::Integer(10), HsonValue::Integer(30)]),
        )
        .unwrap();
        assert!(p.to_source().contains("/* height */"));
        assert!(p.to_source().contains("30"));
    }

    #[test]
    fn regression_p1_12_inline_insertion_keeps_comment_on_previous_field() {
        let mut p = HsonPatcher::parse(".{ a: 1 /* a only */ }").unwrap();
        p.set_field(&["b"], HsonValue::Integer(2)).unwrap();
        assert_eq!(p.to_source(), ".{ a: 1 /* a only */, b: 2 }");
        assert!(p.remove_field(&["b"]).unwrap());
        assert!(
            p.to_source().contains("/* a only */"),
            "removing b must not delete a's comment: {}",
            p.to_source()
        );
    }

    #[test]
    fn regression_p2_05_ensure_map_traverses_existing_list() {
        let mut p = HsonPatcher::parse(".{ items: [.{}] }").unwrap();
        p.ensure_map(&["items".into(), 0usize.into(), "settings".into()])
            .expect("ensure_map through list must succeed");
        p.set(
            &[
                "items".into(),
                0usize.into(),
                "settings".into(),
                "enabled".into(),
            ],
            HsonValue::Bool(true),
        )
        .unwrap();
        let parsed = hson::parse(&p.finish()).unwrap();
        assert_eq!(
            parsed.as_map().unwrap()["items"].as_array().unwrap()[0]
                .as_map()
                .unwrap()["settings"]
                .as_map()
                .unwrap()["enabled"],
            HsonValue::Bool(true)
        );
    }

    #[test]
    fn regression_p2_06_rename_key_rejects_missing_same_name() {
        let mut p = HsonPatcher::parse(".{}").unwrap();
        assert_eq!(
            p.rename_key(&[], "missing", "missing"),
            Err(PatchError::KeyNotFound("missing".into()))
        );
        assert!(
            p.rename_key(&["no_such_parent".into()], "a", "a")
                .is_err()
        );
    }

    #[test]
    fn regression_r2_p1_05_patcher_and_from_value_drop_deep_values_safely() {
        std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(|| {
                let mut deep = HsonValue::Null;
                for _ in 0..100_000 {
                    deep = HsonValue::Array(vec![deep]);
                }
                let mut patcher = HsonPatcher::parse(".{ a: 0 }").unwrap();
                assert!(patcher.set_field(&["a"], deep).is_err());

                let mut deep2 = HsonValue::Null;
                for _ in 0..100_000 {
                    deep2 = HsonValue::Array(vec![deep2]);
                }
                assert!(hson::from_value::<i32>(deep2).is_err());
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn regression_r2_p1_06_and_07_patcher_whole_document_escaped_and_token_budgets() {
        // Escaped backslash doubling exceeds 16 MiB -> must be rejected before allocating/emitting.
        let mut p = HsonPatcher::parse(".{}").unwrap();
        assert!(
            p.set_field(&["s"], HsonValue::String("\\".repeat(9 * 1024 * 1024)))
                .is_err()
        );

        // Cumulative whole-document byte accounting across repeated edits.
        let mut p2 = HsonPatcher::parse(".{}").unwrap();
        p2.set_field(&["a"], HsonValue::String("x".repeat(10 * 1024 * 1024)))
            .expect("10 MiB fits within 16 MiB");
        assert!(
            p2.set_field(&["b"], HsonValue::String("x".repeat(10 * 1024 * 1024)))
                .is_err(),
            "second 10 MiB field would push document over 16 MiB"
        );
        // rename_key must also respect byte budget.
        assert!(
            p2.rename_key(&[], "a", &"k".repeat(7 * 1024 * 1024))
                .is_err(),
            "rename_key pushing document over 16 MiB must fail"
        );

        // Token budget parity with parser: 140k elements exceed MAX_SYNTAX_NODES.
        let mut p3 = HsonPatcher::parse(".{ a: 0 }").unwrap();
        assert!(
            p3.set_field(&["a"], HsonValue::Array(vec![HsonValue::Null; 140_000]))
                .is_err()
        );

        // Exact depth boundary parity with parser: root map is depth 0, field `a` is depth 1.
        // 126 nested arrays around Null puts Null at depth 127 (accepted by parser);
        // 127 nested arrays puts Null at depth 128 (rejected by parser).
        let mut ok_nested = HsonValue::Null;
        for _ in 0..126 {
            ok_nested = HsonValue::Array(vec![ok_nested]);
        }
        let mut p_ok = HsonPatcher::parse(".{ a: 0 }").unwrap();
        p_ok.set_field(&["a"], ok_nested.clone()).expect("depth 127 must succeed");
        assert!(hson::parse(&p_ok.finish()).is_ok());

        let too_deep = HsonValue::Array(vec![ok_nested]);
        let mut p_bad = HsonPatcher::parse(".{ a: 0 }").unwrap();
        assert!(
            p_bad.set_field(&["a"], too_deep).is_err(),
            "depth 128 must be rejected to match parser"
        );
    }

    #[test]
    fn regression_r2_p1_10_failed_composite_patch_and_ensure_map_are_atomic() {
        let mut patcher = HsonPatcher::parse(".{ a: [1, 2] }").unwrap();
        let before = patcher.to_source();
        let result = patcher.set_field(
            &["a"],
            HsonValue::Array(vec![HsonValue::Integer(9), HsonValue::Float(f64::NAN)]),
        );
        assert!(result.is_err());
        assert_eq!(patcher.to_source(), before);

        let mut map_patcher = HsonPatcher::parse(".{ a: .{ x: 1, y: 2 } }").unwrap();
        let before_map = map_patcher.to_source();
        let mut bad_map = crate::hson::HsonMap::new();
        bad_map.insert("x".into(), HsonValue::Integer(9));
        bad_map.insert("y".into(), HsonValue::Float(f64::INFINITY));
        assert!(map_patcher.set_field(&["a"], HsonValue::Map(bad_map)).is_err());
        assert_eq!(map_patcher.to_source(), before_map);

        // ensure_map failing on a later segment must not leave newly created prefix maps behind.
        let mut ensure_patcher = HsonPatcher::parse(".{ existing: 1 }").unwrap();
        let before_ensure = ensure_patcher.to_source();
        assert!(
            ensure_patcher
                .ensure_map(&["missing1".into(), "missing2".into(), 0usize.into()])
                .is_err()
        );
        assert_eq!(ensure_patcher.to_source(), before_ensure);
    }

    #[test]
    fn regression_r2_p1_11_remove_preserves_standalone_pre_comma_comments() {
        let mut patcher = HsonPatcher::parse("[1\n/* keep */\n, 2]").unwrap();
        patcher.remove(&[1usize.into()]).unwrap();
        let out = patcher.to_source();
        assert!(out.contains("/* keep */"), "lost pre-comma comment in: {out}");
        assert_eq!(
            hson::parse(&out).expect("output must parse"),
            HsonValue::Array(vec![HsonValue::Integer(1)])
        );

        let mut inline_seq = HsonPatcher::parse("[1 /* keep */ , 2]").unwrap();
        inline_seq.remove(&[1usize.into()]).unwrap();
        let inline_out = inline_seq.to_source();
        assert!(inline_out.contains("/* keep */"), "lost inline pre-comma comment: {inline_out}");
        assert_eq!(
            hson::parse(&inline_out).expect("inline output must parse"),
            HsonValue::Array(vec![HsonValue::Integer(1)])
        );

        let mut inline_map = HsonPatcher::parse(".{ a: 1 /* keep */ , b: 2 }").unwrap();
        inline_map.remove_field(&["b"]).unwrap();
        let map_out = inline_map.to_source();
        assert!(map_out.contains("/* keep */"), "lost inline map pre-comma comment: {map_out}");
        assert!(hson::parse(&map_out).is_ok());
    }
}
