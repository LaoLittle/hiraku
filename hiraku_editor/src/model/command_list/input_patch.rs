use super::source_patch::slice;
use hiraku_script::ast::{ExprKind, Stmt};

/// Structured model for `InputPermissions` inside `InputPatch` (`story.input` / `story.withInput`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InputPermissionsModel {
    pub advance: Option<bool>,
    pub pause: Option<bool>,
    pub fast_forward: Option<bool>,
    pub skip_movie: Option<bool>,
    pub auto: Option<bool>,
    pub visibility: Option<bool>,
    pub history: Option<bool>,
    pub rollback: Option<bool>,
    /// Preserved raw list expression for `actions: [...]` if present.
    pub actions: Option<String>,
}

impl InputPermissionsModel {
    pub fn is_empty(&self) -> bool {
        self.advance.is_none()
            && self.pause.is_none()
            && self.fast_forward.is_none()
            && self.skip_movie.is_none()
            && self.auto.is_none()
            && self.visibility.is_none()
            && self.history.is_none()
            && self.rollback.is_none()
            && self.actions.as_deref().is_none_or(|s| s.trim().is_empty())
    }
}

/// Structured model for `InputPatch` records (`.{ enabled: false, fastForward: false, auto: false, permissions: .{ ... } }`)
/// shared by `story.input(...)` and `story.withInput(...)`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InputPatchModel {
    pub enabled: Option<bool>,
    pub fast_forward: Option<bool>,
    pub auto: Option<bool>,
    pub permissions: Option<InputPermissionsModel>,
}

/// Parses an `InputPatch` record literal (`.{ enabled: false, fastForward: false, auto: false, permissions: .{ ... } }`).
pub fn parse_input_patch_expr(expr_src: &str) -> Option<InputPatchModel> {
    let trimmed = expr_src.trim();
    if trimmed.is_empty() {
        return Some(InputPatchModel::default());
    }
    let wrapper = format!("let _v = {trimmed}\n");
    let program = hiraku_script::parse_program(&wrapper).ok()?;
    let Stmt::Let { value, .. } = program.statements.first()? else {
        return None;
    };
    let fields = match &value.kind {
        ExprKind::StructLiteral(fields) | ExprKind::TypedStructLiteral { fields, .. } => fields,
        _ => return None,
    };
    let mut patch = InputPatchModel::default();
    for f in fields {
        match f.name.as_str() {
            "enabled" => {
                let ExprKind::Bool(b) = f.value.kind else {
                    return None;
                };
                patch.enabled = Some(b);
            }
            "fastForward" => {
                let ExprKind::Bool(b) = f.value.kind else {
                    return None;
                };
                patch.fast_forward = Some(b);
            }
            "auto" => {
                let ExprKind::Bool(b) = f.value.kind else {
                    return None;
                };
                patch.auto = Some(b);
            }
            "permissions" => {
                let p_fields = match &f.value.kind {
                    ExprKind::StructLiteral(pf) | ExprKind::TypedStructLiteral { fields: pf, .. } => {
                        pf
                    }
                    _ => return None,
                };
                let mut perms = InputPermissionsModel::default();
                for pf in p_fields {
                    if pf.name == "actions" {
                        perms.actions = Some(slice(&wrapper, pf.value.span.start..pf.value.span.end));
                        continue;
                    }
                    let ExprKind::Bool(b) = pf.value.kind else {
                        return None;
                    };
                    match pf.name.as_str() {
                        "advance" => perms.advance = Some(b),
                        "pause" => perms.pause = Some(b),
                        "fastForward" => perms.fast_forward = Some(b),
                        "skipMovie" => perms.skip_movie = Some(b),
                        "auto" => perms.auto = Some(b),
                        "visibility" => perms.visibility = Some(b),
                        "history" => perms.history = Some(b),
                        "rollback" => perms.rollback = Some(b),
                        _ => return None,
                    }
                }
                patch.permissions = Some(perms);
            }
            _ => return None,
        }
    }
    Some(patch)
}

/// Serializes an [`InputPatchModel`] into canonical `.hks` record literal syntax.
pub fn format_input_patch_expr(patch: &InputPatchModel) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(v) = patch.enabled {
        parts.push(format!("enabled: {v}"));
    }
    if let Some(v) = patch.fast_forward {
        parts.push(format!("fastForward: {v}"));
    }
    if let Some(v) = patch.auto {
        parts.push(format!("auto: {v}"));
    }
    if let Some(perms) = &patch.permissions
        && !perms.is_empty()
    {
        let mut p_parts: Vec<String> = Vec::new();
        for (k, opt) in [
            ("advance", perms.advance),
            ("pause", perms.pause),
            ("fastForward", perms.fast_forward),
            ("skipMovie", perms.skip_movie),
            ("auto", perms.auto),
            ("visibility", perms.visibility),
            ("history", perms.history),
            ("rollback", perms.rollback),
        ] {
            if let Some(b) = opt {
                p_parts.push(format!("{k}: {b}"));
            }
        }
        if let Some(actions) = perms.actions.as_deref()
            && !actions.trim().is_empty()
        {
            p_parts.push(format!("actions: {}", actions.trim()));
        }
        if !p_parts.is_empty() {
            parts.push(format!("permissions: .{{ {} }}", p_parts.join(", ")));
        }
    }
    if parts.is_empty() {
        ".{}".to_string()
    } else {
        format!(".{{ {} }}", parts.join(", "))
    }
}
