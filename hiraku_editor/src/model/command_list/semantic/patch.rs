//! Trivia-preserving minimal source edits.
//!
//! Plans compare an original semantic node (parsed with spans) against an edited copy and emit
//! the smallest byte-range replacements, so untouched annotations, `<T>` type arguments,
//! comments, and spacing survive every Inspector edit.

use std::ops::Range;

use super::classify::{AssignmentCommand, SemanticStatement, VariableCommand};
use super::operations::{BoundInvocation, CompletionMode, ResultBinding};
use super::values::{ProfileFallback, ProfileRead, TypeSelection, ValueExpr};
use super::precedence::ELVIS;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourcePatch {
    pub range: Range<usize>,
    pub replacement: String,
}

impl SourcePatch {
    pub fn replace(range: Range<usize>, replacement: impl Into<String>) -> Self {
        Self {
            range,
            replacement: replacement.into(),
        }
    }

    pub fn insert(at: usize, text: impl Into<String>) -> Self {
        Self::replace(at..at, text)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EditSyntaxMode {
    #[default]
    Hks,
    Hson,
    Raw,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProtectedSpan {
    pub range: Range<usize>,
    pub expected_text: String,
}

/// Composable semantic/domain post-patch check evaluated by [`EditPlan::apply_with_postconditions`].
pub trait EditPostcondition {
    fn verify(&self, original_source: &str, patched_source: &str) -> Result<(), String>;
}

impl EditPostcondition for () {
    fn verify(&self, _original_source: &str, _patched_source: &str) -> Result<(), String> {
        Ok(())
    }
}

impl<F> EditPostcondition for F
where
    F: Fn(&str, &str) -> Result<(), String>,
{
    fn verify(&self, original_source: &str, patched_source: &str) -> Result<(), String> {
        (self)(original_source, patched_source)
    }
}

impl<T: EditPostcondition> EditPostcondition for [T] {
    fn verify(&self, original_source: &str, patched_source: &str) -> Result<(), String> {
        for item in self {
            item.verify(original_source, patched_source)?;
        }
        Ok(())
    }
}

impl<T: EditPostcondition, const N: usize> EditPostcondition for [T; N] {
    fn verify(&self, original_source: &str, patched_source: &str) -> Result<(), String> {
        self.as_slice().verify(original_source, patched_source)
    }
}

impl<T: EditPostcondition> EditPostcondition for Vec<T> {
    fn verify(&self, original_source: &str, patched_source: &str) -> Result<(), String> {
        self.as_slice().verify(original_source, patched_source)
    }
}

impl<T: EditPostcondition> EditPostcondition for &[T] {
    fn verify(&self, original_source: &str, patched_source: &str) -> Result<(), String> {
        (*self).verify(original_source, patched_source)
    }
}

impl<T: EditPostcondition, const N: usize> EditPostcondition for &[T; N] {
    fn verify(&self, original_source: &str, patched_source: &str) -> Result<(), String> {
        self.as_slice().verify(original_source, patched_source)
    }
}

impl<T: EditPostcondition> EditPostcondition for &Vec<T> {
    fn verify(&self, original_source: &str, patched_source: &str) -> Result<(), String> {
        self.as_slice().verify(original_source, patched_source)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditPlanError {
    StaleGeneration {
        expected: u64,
        actual: u64,
    },
    OutOfBounds(Range<usize>),
    NotCharBoundary(usize),
    Overlap(Range<usize>, Range<usize>),
    ProtectedSpanModified {
        protected: Range<usize>,
        expected_text: String,
    },
    /// The edited source no longer parses cleanly in the target syntax mode (`HKS` or `HSON`).
    Invalid(String),
    /// A caller-supplied semantic or domain postcondition failed on the patched source.
    PostconditionFailed(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EditPlan {
    pub patches: Vec<SourcePatch>,
    /// Optional expected `source_generation` of the target document. When `Some(expected)`,
    /// applying against `actual != expected` fails with [`EditPlanError::StaleGeneration`].
    pub expected_generation: Option<u64>,
    /// Byte spans in the base source that must never be overlapped by any patch and must remain
    /// byte-for-byte identical at their shifted offsets in the patched output.
    pub protected_spans: Vec<ProtectedSpan>,
    /// Target syntax mode checked by [`Self::apply_validated`] and [`Self::apply_with_postconditions`].
    pub syntax_mode: EditSyntaxMode,
}

impl EditPlan {
    pub fn new(patches: Vec<SourcePatch>) -> Self {
        Self {
            patches,
            ..Default::default()
        }
    }

    pub fn with_expected_generation(mut self, generation: u64) -> Self {
        self.expected_generation = Some(generation);
        self
    }

    pub fn with_syntax_mode(mut self, mode: EditSyntaxMode) -> Self {
        self.syntax_mode = mode;
        self
    }

    pub fn for_hson(mut self) -> Self {
        self.syntax_mode = EditSyntaxMode::Hson;
        self
    }

    pub fn with_protected_span(
        mut self,
        range: Range<usize>,
        expected_text: impl Into<String>,
    ) -> Self {
        self.protected_spans.push(ProtectedSpan {
            range,
            expected_text: expected_text.into(),
        });
        self
    }

    pub fn protect_span(mut self, source: &str, range: Range<usize>) -> Result<Self, EditPlanError> {
        if range.start > range.end || range.end > source.len() {
            return Err(EditPlanError::OutOfBounds(range));
        }
        for at in [range.start, range.end] {
            if !source.is_char_boundary(at) {
                return Err(EditPlanError::NotCharBoundary(at));
            }
        }
        let expected_text = source[range.clone()].to_string();
        self.protected_spans.push(ProtectedSpan {
            range,
            expected_text,
        });
        Ok(self)
    }

    pub fn check_generation(&self, actual_generation: u64) -> Result<(), EditPlanError> {
        if let Some(expected) = self.expected_generation
            && expected != actual_generation
        {
            return Err(EditPlanError::StaleGeneration {
                expected,
                actual: actual_generation,
            });
        }
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.patches.is_empty()
    }

    pub fn push(&mut self, patch: SourcePatch) {
        self.patches.push(patch);
    }

    pub fn extend(&mut self, other: EditPlan) {
        self.patches.extend(other.patches);
        self.protected_spans.extend(other.protected_spans);
        if self.expected_generation.is_none() {
            self.expected_generation = other.expected_generation;
        }
    }

    /// Applies all patches (in any order) after checking bounds, UTF-8 boundaries, overlap,
    /// and byte-exact preservation of all [`Self::protected_spans`].
    pub fn apply(&self, source: &str) -> Result<String, EditPlanError> {
        let mut patches: Vec<&SourcePatch> = self.patches.iter().collect();
        patches.sort_by_key(|p| (p.range.start, p.range.end));
        for p in &patches {
            if p.range.start > p.range.end || p.range.end > source.len() {
                return Err(EditPlanError::OutOfBounds(p.range.clone()));
            }
            for at in [p.range.start, p.range.end] {
                if !source.is_char_boundary(at) {
                    return Err(EditPlanError::NotCharBoundary(at));
                }
            }
        }
        for pair in patches.windows(2) {
            let (a, b) = (&pair[0].range, &pair[1].range);
            // Two insertions at one point are ambiguous; a replacement must not overlap another.
            if b.start < a.end || (a == b && a.is_empty()) {
                return Err(EditPlanError::Overlap(a.clone(), b.clone()));
            }
        }
        for prot in &self.protected_spans {
            if prot.range.start > prot.range.end || prot.range.end > source.len() {
                return Err(EditPlanError::OutOfBounds(prot.range.clone()));
            }
            for at in [prot.range.start, prot.range.end] {
                if !source.is_char_boundary(at) {
                    return Err(EditPlanError::NotCharBoundary(at));
                }
            }
            if source[prot.range.clone()] != prot.expected_text {
                return Err(EditPlanError::ProtectedSpanModified {
                    protected: prot.range.clone(),
                    expected_text: prot.expected_text.clone(),
                });
            }
            for p in &patches {
                let touches_protected = if p.range.is_empty() {
                    p.range.start > prot.range.start && p.range.start < prot.range.end
                } else if prot.range.is_empty() {
                    prot.range.start >= p.range.start && prot.range.start <= p.range.end
                } else {
                    p.range.start < prot.range.end && prot.range.start < p.range.end
                };
                if touches_protected {
                    return Err(EditPlanError::ProtectedSpanModified {
                        protected: prot.range.clone(),
                        expected_text: prot.expected_text.clone(),
                    });
                }
            }
        }
        let mut out = String::with_capacity(source.len());
        let mut cursor = 0;
        for p in &patches {
            out.push_str(&source[cursor..p.range.start]);
            out.push_str(&p.replacement);
            cursor = p.range.end;
        }
        out.push_str(&source[cursor..]);

        for prot in &self.protected_spans {
            let mut delta_before = 0isize;
            for p in &patches {
                if p.range.end < prot.range.start
                    || (p.range.end == prot.range.start && (p.range.start < prot.range.start || !prot.range.is_empty()))
                {
                    delta_before +=
                        p.replacement.len() as isize - (p.range.end - p.range.start) as isize;
                }
            }
            let mapped_start = (prot.range.start as isize + delta_before) as usize;
            let mapped_end = mapped_start + (prot.range.end - prot.range.start);
            if out.get(mapped_start..mapped_end) != Some(prot.expected_text.as_str()) {
                return Err(EditPlanError::ProtectedSpanModified {
                    protected: prot.range.clone(),
                    expected_text: prot.expected_text.clone(),
                });
            }
        }

        Ok(out)
    }

    /// Like [`Self::apply`], but also requires the result to parse cleanly according to [`Self::syntax_mode`].
    pub fn apply_validated(&self, source: &str) -> Result<String, EditPlanError> {
        let out = self.apply(source)?;
        match self.syntax_mode {
            EditSyntaxMode::Hks => hiraku_script::parse_program(&out).map(|_| out).map_err(|errors| {
                EditPlanError::Invalid(
                    errors
                        .first()
                        .map(|e| format!("{e:?}"))
                        .unwrap_or_default(),
                )
            }),
            EditSyntaxMode::Hson => hiraku_script::hson::parse(&out)
                .map(|_| out)
                .map_err(|err| EditPlanError::Invalid(err.to_string())),
            EditSyntaxMode::Raw => Ok(out),
        }
    }

    /// Verifies `actual_generation` against [`Self::expected_generation`], applies non-overlapping
    /// UTF-8 spans while verifying [`Self::protected_spans`], re-parses the target syntax, and
    /// executes composable semantic/domain `postconditions`.
    pub fn apply_with_postconditions<P: EditPostcondition>(
        &self,
        source: &str,
        actual_generation: u64,
        postconditions: P,
    ) -> Result<String, EditPlanError> {
        self.check_generation(actual_generation)?;
        let out = self.apply_validated(source)?;
        postconditions
            .verify(source, &out)
            .map_err(EditPlanError::PostconditionFailed)?;
        Ok(out)
    }
}

/// Result classification of one Inspector edit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditOutcome {
    Unchanged,
    /// Only values changed; rows keep their entities.
    ValueChanged(EditPlan),
    /// Shape changed (different operation, binding, arity or completion).
    StructureChanged(EditPlan),
}

fn plan_profile_read(source: &str, old: &ProfileRead, new: &ProfileRead) -> Option<EditPlan> {
    let spans = old.spans.as_ref()?;
    let mut plan = EditPlan::default();
    if old.key != new.key {
        plan.extend(plan_value_edit(source, spans.key.clone(), &old.key, &new.key));
    }
    if old.ty != new.ty {
        match (&spans.type_args, new.ty.type_argument()) {
            (Some(range), Some(ty)) => plan.push(SourcePatch::replace(range.clone(), format!("<{ty}>"))),
            (Some(range), None) => plan.push(SourcePatch::replace(range.clone(), "")),
            (None, Some(ty)) => plan.push(SourcePatch::insert(spans.callee_end, format!("<{ty}>"))),
            (None, None) => {}
        }
    }
    if old.fallback != new.fallback {
        match (&spans.fallback, new.fallback.to_hks()) {
            (Some(range), Some(text)) => {
                if let (ProfileFallback::Expr(o), ProfileFallback::Expr(n)) = (&old.fallback, &new.fallback) {
                    plan.extend(plan_value_edit(source, range.clone(), o, n));
                } else {
                    plan.push(SourcePatch::replace(range.clone(), text));
                }
            }
            // Drop ` ?: fallback` entirely, keeping the call text.
            (Some(_), None) => plan.push(SourcePatch::replace(spans.call.end..spans.whole.end, "")),
            (None, Some(text)) => plan.push(SourcePatch::insert(spans.call.end, format!(" ?: {text}"))),
            (None, None) => {}
        }
    }
    Some(plan)
}

/// Minimal edit turning `old` (occupying `outer` in `source`) into `new`. `outer` must be a full
/// expression slot (initializer, argument, assignment value).
pub fn plan_value_edit(source: &str, outer: Range<usize>, old: &ValueExpr, new: &ValueExpr) -> EditPlan {
    if old == new {
        return EditPlan::default();
    }
    if let (ValueExpr::ProfileRead(o), ValueExpr::ProfileRead(n)) = (old, new)
        && let Some(plan) = plan_profile_read(source, o, n)
    {
        return plan;
    }
    let range = old.spanned_range().unwrap_or(outer);
    EditPlan::new(vec![SourcePatch::replace(range, new.to_hks())])
}

fn plan_binding(source: &str, statement_start: usize, op_start: usize, old: &Option<ResultBinding>, new: &Option<ResultBinding>) -> EditPlan {
    let mut plan = EditPlan::default();
    if old == new {
        return plan;
    }
    let _ = source;
    let prefix = new.as_ref().map(ResultBinding::to_hks_prefix).unwrap_or_default();
    plan.push(SourcePatch::replace(statement_start..op_start, prefix));
    plan
}

/// Minimal edit for an invocation statement. Same-callee, same-arity edits patch only changed
/// arguments; anything else replaces the operation text.
pub fn plan_invocation_edit(source: &str, old: &BoundInvocation, new: &BoundInvocation) -> EditOutcome {
    if old == new {
        return EditOutcome::Unchanged;
    }
    let Some(spans) = &old.spans else {
        return EditOutcome::StructureChanged(EditPlan::default());
    };
    let mut plan = plan_binding(source, spans.statement.start, spans.operation.start, &old.binding, &new.binding);
    let mut structural = old.binding != new.binding || old.completion != new.completion;
    if old.operation != new.operation {
        let old_shape = old.operation.call_shape();
        let new_shape = new.operation.call_shape();
        match (old_shape, new_shape) {
            (Some(o), Some(n))
                if o.callee == n.callee
                    && o.type_argument == n.type_argument
                    && o.args.len() == n.args.len()
                    && o.args.len() == spans.args.len() =>
            {
                for ((oa, na), range) in o.args.iter().zip(&n.args).zip(&spans.args) {
                    let (ov, nv) = (oa.value(), na.value());
                    if ov != nv {
                        // A labeled argument span includes `label:`; patch the value part only.
                        let value_range = value_range_in_arg(source, range);
                        plan.extend(plan_value_edit(source, value_range, ov, nv));
                    }
                }
            }
            _ => {
                structural = true;
                plan.push(SourcePatch::replace(spans.operation.clone(), new.operation.to_hks()));
            }
        }
    }
    match (old.completion, new.completion) {
        (CompletionMode::Direct, CompletionMode::Await) => {
            plan.push(SourcePatch::insert(spans.statement.end, ".await()"));
        }
        (CompletionMode::Await, CompletionMode::Direct) => {
            plan.push(SourcePatch::replace(spans.operation.end..spans.statement.end, ""));
        }
        _ => {}
    }
    if structural {
        EditOutcome::StructureChanged(plan)
    } else if plan.is_empty() {
        EditOutcome::Unchanged
    } else {
        EditOutcome::ValueChanged(plan)
    }
}

fn value_range_in_arg(source: &str, arg: &Range<usize>) -> Range<usize> {
    let text = source.get(arg.clone()).unwrap_or("");
    // `label: value` (labels are identifiers, so the first `:` not inside a string is the colon).
    if let Some(colon) = text.find(':')
        && text[..colon].trim().chars().all(|c| c.is_alphanumeric() || c == '_')
        && !text[..colon].trim().is_empty()
        && !text[colon + 1..].starts_with(':')
    {
        let rest = &text[colon + 1..];
        let lead = rest.len() - rest.trim_start().len();
        return arg.start + colon + 1 + lead..arg.end;
    }
    arg.clone()
}

/// Minimal edit for `let` / `var` / `global` statements.
pub fn plan_variable_edit(source: &str, old: &VariableCommand, new: &VariableCommand) -> EditOutcome {
    if old == new {
        return EditOutcome::Unchanged;
    }
    let Some(spans) = &old.spans else {
        return EditOutcome::StructureChanged(EditPlan::default());
    };
    let (o, n) = (&old.binding, &new.binding);
    let mut plan = EditPlan::default();
    let mut structural = false;
    if o.keyword() != n.keyword() {
        structural = true;
        plan.push(SourcePatch::replace(spans.statement.start..spans.name.start, format!("{} ", n.keyword())));
    }
    if o.name != n.name {
        plan.push(SourcePatch::replace(spans.name.clone(), n.name.clone()));
    }
    if o.annotation != n.annotation {
        structural = true;
        match (&spans.annotation, &n.annotation) {
            (Some(range), Some(ty)) => plan.push(SourcePatch::replace(range.clone(), ty.clone())),
            (Some(range), None) => plan.push(SourcePatch::replace(spans.name.end..range.end, "")),
            (None, Some(ty)) => plan.push(SourcePatch::insert(spans.name.end, format!(": {ty}"))),
            (None, None) => {}
        }
    }
    match (&old.value, &new.value, &spans.value) {
        (Some(ov), Some(nv), Some(range)) => plan.extend(plan_value_edit(source, range.clone(), ov, nv)),
        (None, Some(nv), _) => {
            structural = true;
            plan.push(SourcePatch::insert(spans.statement.end, format!(" = {}", nv.to_hks())));
        }
        (Some(_), None, Some(range)) => {
            structural = true;
            let end_of_decl = spans.annotation.as_ref().map(|r| r.end).unwrap_or(spans.name.end);
            plan.push(SourcePatch::replace(end_of_decl..range.end, ""));
        }
        _ => {}
    }
    match (structural, plan.is_empty()) {
        (true, _) => EditOutcome::StructureChanged(plan),
        (false, true) => EditOutcome::Unchanged,
        (false, false) => EditOutcome::ValueChanged(plan),
    }
}

pub fn plan_assignment_edit(source: &str, old: &AssignmentCommand, new: &AssignmentCommand) -> EditOutcome {
    if old == new {
        return EditOutcome::Unchanged;
    }
    let Some(spans) = &old.spans else {
        return EditOutcome::StructureChanged(EditPlan::default());
    };
    let mut plan = EditPlan::default();
    if old.target != new.target {
        plan.push(SourcePatch::replace(spans.target.clone(), new.target.clone()));
    }
    plan.extend(plan_value_edit(source, spans.value.clone(), &old.value, &new.value));
    if plan.is_empty() {
        EditOutcome::Unchanged
    } else {
        EditOutcome::ValueChanged(plan)
    }
}

/// Plans an edit between two semantic statements; a kind change replaces the whole statement.
pub fn plan_statement_edit(source: &str, old: &SemanticStatement, new: &SemanticStatement) -> EditOutcome {
    match (old, new) {
        (SemanticStatement::Invoke(o), SemanticStatement::Invoke(n)) => plan_invocation_edit(source, o, n),
        (SemanticStatement::Variable(o), SemanticStatement::Variable(n)) => plan_variable_edit(source, o, n),
        (SemanticStatement::Assign(o), SemanticStatement::Assign(n)) => plan_assignment_edit(source, o, n),
        _ => match old.statement_span() {
            Some(range) => EditOutcome::StructureChanged(EditPlan::new(vec![
                SourcePatch::replace(range, new.to_hks()),
            ])),
            None => EditOutcome::StructureChanged(EditPlan::default()),
        },
    }
}

impl EditOutcome {
    pub fn plan(&self) -> Option<&EditPlan> {
        match self {
            Self::Unchanged => None,
            Self::ValueChanged(plan) | Self::StructureChanged(plan) => Some(plan),
        }
    }
}

/// Convenience: change only the type selection of a profile read in place.
pub fn with_profile_type(value: &ValueExpr, ty: TypeSelection) -> ValueExpr {
    match value {
        ValueExpr::ProfileRead(read) => ValueExpr::ProfileRead(ProfileRead {
            ty,
            ..read.clone()
        }),
        other => other.clone(),
    }
}

/// Renders a fallback operand at Elvis precedence (exposed for condition builders).
pub fn render_fallback(value: &ValueExpr) -> String {
    value.to_hks_min(ELVIS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_plan_enforces_expected_generation_protected_spans_and_composable_postconditions() {
        let src = "bg(\"bg/default\").tint(255, 128, 64, /* keep */ fadeAlpha)\n";
        let r_start = src.find("255").unwrap();
        let g_start = src.find("128").unwrap();
        let alpha_start = src.find("fadeAlpha").unwrap();
        let alpha_range = alpha_start..alpha_start + "fadeAlpha".len();

        let plan = EditPlan::new(vec![
            SourcePatch::replace(r_start..r_start + 3, "10"),
            SourcePatch::replace(g_start..g_start + 3, "200"),
        ])
        .with_expected_generation(7)
        .protect_span(src, alpha_range.clone())
        .expect("protect fadeAlpha span");

        // 1. Stale generation is rejected before touching or parsing.
        assert_eq!(
            plan.apply_with_postconditions(src, 8, ()),
            Err(EditPlanError::StaleGeneration {
                expected: 7,
                actual: 8,
            })
        );

        // 2. Composable postcondition slice succeeds when all callbacks pass.
        let checks: [fn(&str, &str) -> Result<(), String>; 2] = [
            |_orig, patched| {
                if patched.contains("/* keep */ fadeAlpha") {
                    Ok(())
                } else {
                    Err("comment or fadeAlpha missing".into())
                }
            },
            |_orig, patched| {
                if patched.contains(".tint(10, 200, 64, /* keep */ fadeAlpha)") {
                    Ok(())
                } else {
                    Err(format!("unexpected patched output: {patched}"))
                }
            },
        ];
        let patched = plan
            .apply_with_postconditions(src, 7, &checks)
            .expect("valid postconditions");
        assert_eq!(
            patched,
            "bg(\"bg/default\").tint(10, 200, 64, /* keep */ fadeAlpha)\n"
        );

        // 3. Failing semantic postcondition rejects the patch with `PostconditionFailed`.
        let err = plan
            .apply_with_postconditions(src, 7, |_orig: &str, _patched: &str| {
                Err("receiver contract mismatch".to_string())
            })
            .unwrap_err();
        assert_eq!(
            err,
            EditPlanError::PostconditionFailed("receiver contract mismatch".to_string())
        );

        // 4. Attempting to patch over a ProtectedSpan is rejected with `ProtectedSpanModified`.
        let bad_plan = EditPlan::new(vec![SourcePatch::replace(alpha_range.clone(), "255")])
            .protect_span(src, alpha_range.clone())
            .unwrap();
        assert_eq!(
            bad_plan.apply_with_postconditions(src, 1, ()),
            Err(EditPlanError::ProtectedSpanModified {
                protected: alpha_range,
                expected_text: "fadeAlpha".to_string(),
            })
        );

        // 5. HSON syntax mode validates HSON structure and rejects broken HSON.
        let hson_src = ".{\n    canvasSize: (1920, 1080),\n    blendSpace: .srgb,\n}\n";
        let srgb_pos = hson_src.find(".srgb").unwrap();
        let valid_hson_plan =
            EditPlan::new(vec![SourcePatch::replace(srgb_pos..srgb_pos + 5, ".linear")])
                .for_hson()
                .with_expected_generation(1);
        assert_eq!(
            valid_hson_plan
                .apply_with_postconditions(hson_src, 1, ())
                .unwrap(),
            ".{\n    canvasSize: (1920, 1080),\n    blendSpace: .linear,\n}\n"
        );

        let broken_hson_plan =
            EditPlan::new(vec![SourcePatch::replace(srgb_pos..srgb_pos + 5, ".{")])
                .for_hson();
        assert!(matches!(
            broken_hson_plan.apply_with_postconditions(hson_src, 1, ()),
            Err(EditPlanError::Invalid(_))
        ));
    }
}
