use std::collections::BTreeMap;

use super::source_patch::slice;
use hiraku_script::ast::{ExprKind, Stmt};

/// Structured model for `InputPermissions` inside `InputPatch` (`story.input` / `story.withInput`).
///
/// Supports mixed literal + `Driven` (`fx`) permission expressions and preserves empty
/// `permissions: .{}` blocks (`EmptyContainerPolicy::Preserve`, Astra §5.5 P0).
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
    /// Runtime HKS driver expressions for permission fields (e.g. `advance: canAdvance`).
    pub driven_fields: BTreeMap<String, String>,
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
            && self.driven_fields.is_empty()
    }
}

/// Structured model for `InputPatch` records (`.{ enabled: false, fastForward: false, auto: false, permissions: .{ ... } }`)
/// shared by `story.input(...)` and `story.withInput(...)`.
///
/// Supports mixed literal + `Driven` (`fx`) fields (such as `enabled: !isCutscene`) without
/// falling back to whole-record `RawExpr`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InputPatchModel {
    pub enabled: Option<bool>,
    pub fast_forward: Option<bool>,
    pub auto: Option<bool>,
    pub permissions: Option<InputPermissionsModel>,
    /// Runtime HKS driver expressions for top-level fields (e.g. `"enabled" -> "!isCutscene"`).
    pub driven_fields: BTreeMap<String, String>,
}

/// Parses an `InputPatch` record literal (including mixed literal + `Driven` HKS expressions such
/// as `.{ enabled: !isCutscene, permissions: .{ advance: false } }`).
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
        let raw_val = slice(&wrapper, f.value.span.start..f.value.span.end)
            .trim()
            .to_owned();
        match f.name.as_str() {
            "enabled" => match f.value.kind {
                ExprKind::Bool(b) => patch.enabled = Some(b),
                ExprKind::Null => patch.enabled = None,
                _ => {
                    patch.driven_fields.insert("enabled".into(), raw_val);
                }
            },
            "fastForward" => match f.value.kind {
                ExprKind::Bool(b) => patch.fast_forward = Some(b),
                ExprKind::Null => patch.fast_forward = None,
                _ => {
                    patch.driven_fields.insert("fastForward".into(), raw_val);
                }
            },
            "auto" => match f.value.kind {
                ExprKind::Bool(b) => patch.auto = Some(b),
                ExprKind::Null => patch.auto = None,
                _ => {
                    patch.driven_fields.insert("auto".into(), raw_val);
                }
            },
            "permissions" => match &f.value.kind {
                ExprKind::StructLiteral(p_fields)
                | ExprKind::TypedStructLiteral {
                    fields: p_fields, ..
                } => {
                    let mut perms = InputPermissionsModel::default();
                    for pf in p_fields {
                        let p_raw = slice(&wrapper, pf.value.span.start..pf.value.span.end)
                            .trim()
                            .to_owned();
                        if pf.name == "actions" {
                            perms.actions = Some(p_raw);
                            continue;
                        }
                        if !matches!(
                            pf.name.as_str(),
                            "advance"
                                | "pause"
                                | "fastForward"
                                | "skipMovie"
                                | "auto"
                                | "visibility"
                                | "history"
                                | "rollback"
                        ) {
                            return None;
                        }
                        if let ExprKind::Bool(b) = pf.value.kind {
                            match pf.name.as_str() {
                                "advance" => perms.advance = Some(b),
                                "pause" => perms.pause = Some(b),
                                "fastForward" => perms.fast_forward = Some(b),
                                "skipMovie" => perms.skip_movie = Some(b),
                                "auto" => perms.auto = Some(b),
                                "visibility" => perms.visibility = Some(b),
                                "history" => perms.history = Some(b),
                                "rollback" => perms.rollback = Some(b),
                                _ => {}
                            }
                        } else {
                            perms.driven_fields.insert(pf.name.clone(), p_raw);
                        }
                    }
                    patch.permissions = Some(perms);
                }
                ExprKind::Null => patch.permissions = None,
                _ => {
                    patch.driven_fields.insert("permissions".into(), raw_val);
                }
            },
            _ => return None,
        }
    }
    Some(patch)
}

/// Serializes an [`InputPatchModel`] into canonical `.hks` record literal syntax, honoring
/// `EmptyContainerPolicy::Preserve` on explicit `permissions: .{}` containers (Astra §5.5 P0).
pub fn format_input_patch_expr(patch: &InputPatchModel) -> String {
    let mut parts: Vec<String> = Vec::new();
    for (k, opt) in [
        ("enabled", patch.enabled),
        ("fastForward", patch.fast_forward),
        ("auto", patch.auto),
    ] {
        if let Some(expr) = patch.driven_fields.get(k) {
            parts.push(format!("{k}: {expr}"));
        } else if let Some(v) = opt {
            parts.push(format!("{k}: {v}"));
        }
    }
    if let Some(expr) = patch.driven_fields.get("permissions") {
        parts.push(format!("permissions: {expr}"));
    } else if let Some(perms) = &patch.permissions {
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
            if let Some(expr) = perms.driven_fields.get(k) {
                p_parts.push(format!("{k}: {expr}"));
            } else if let Some(b) = opt {
                p_parts.push(format!("{k}: {b}"));
            }
        }
        if let Some(actions) = perms.actions.as_deref()
            && !actions.trim().is_empty()
        {
            p_parts.push(format!("actions: {}", actions.trim()));
        }
        if p_parts.is_empty() {
            // Astra §5.5 P0: `permissions: .{}` reconstructs defaults, distinct from omitting `permissions`!
            parts.push("permissions: .{}".to_owned());
        } else {
            parts.push(format!("permissions: .{{ {} }}", p_parts.join(", ")));
        }
    }
    if parts.is_empty() {
        ".{}".to_string()
    } else {
        format!(".{{ {} }}", parts.join(", "))
    }
}
