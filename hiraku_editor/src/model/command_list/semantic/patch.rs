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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditPlanError {
    OutOfBounds(Range<usize>),
    NotCharBoundary(usize),
    Overlap(Range<usize>, Range<usize>),
    /// The edited source no longer parses as HKS.
    Invalid(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EditPlan {
    pub patches: Vec<SourcePatch>,
}

impl EditPlan {
    pub fn is_empty(&self) -> bool {
        self.patches.is_empty()
    }

    pub fn push(&mut self, patch: SourcePatch) {
        self.patches.push(patch);
    }

    pub fn extend(&mut self, other: EditPlan) {
        self.patches.extend(other.patches);
    }

    /// Applies all patches (in any order) after checking bounds, UTF-8 boundaries and overlap.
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
        let mut out = String::with_capacity(source.len());
        let mut cursor = 0;
        for p in patches {
            out.push_str(&source[cursor..p.range.start]);
            out.push_str(&p.replacement);
            cursor = p.range.end;
        }
        out.push_str(&source[cursor..]);
        Ok(out)
    }

    /// Like [`Self::apply`], but also requires the result to parse as an HKS program.
    pub fn apply_validated(&self, source: &str) -> Result<String, EditPlanError> {
        let out = self.apply(source)?;
        hiraku_script::parse_program(&out)
            .map(|_| out)
            .map_err(|errors| {
                EditPlanError::Invalid(
                    errors
                        .first()
                        .map(|e| format!("{e:?}"))
                        .unwrap_or_default(),
                )
            })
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
    EditPlan {
        patches: vec![SourcePatch::replace(range, new.to_hks())],
    }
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
            Some(range) => EditOutcome::StructureChanged(EditPlan {
                patches: vec![SourcePatch::replace(range, new.to_hks())],
            }),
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
