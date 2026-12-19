//! Semantic model for scoped trailing-block containers (`story.withClickSkip`, `story.withInput`,
//! `ui.withRole`, and custom trailing-block project helpers).

use hiraku_script::ast::{Expr, ExprKind};

use super::classify::{SemanticContext, call_path};
use super::operations::CallArg;
use super::values::{LiteralValue, ValueExpr, parse_value};
use crate::model::command_list::{InputPatchModel, format_input_patch_expr};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScopedCommand {
    /// `story.withClickSkip()` or `story.withClickSkip(enabled)`.
    ClickSkip { enabled: Option<bool> },
    /// `story.withInput(.{ ... }) { ... }`.
    WithInput { patch: InputPatchModel },
    /// `ui.withRole(.dialogue, @ui.dialogue.view) { ... }`.
    WithUiRole { role: ValueExpr, screen: ValueExpr },
    /// Custom or non-literal scoped container block.
    Custom { callee: String, args: Vec<CallArg> },
}

impl ScopedCommand {
    pub fn from_call_expr(
        source: &str,
        expr: &Expr,
        ctx: Option<&SemanticContext<'_>>,
    ) -> Option<Self> {
        let ExprKind::Call {
            callee,
            arguments,
            trailing_block: Some(_),
            ..
        } = &expr.kind
        else {
            return None;
        };
        let name = call_path(callee)?;
        let args: Vec<CallArg> = arguments
            .iter()
            .map(|a| CallArg {
                label: a.label.clone(),
                value: parse_value(source, &a.value, ctx),
            })
            .collect();
        let unlabeled = args.iter().all(|a| a.label.is_none());
        match (name.as_str(), args.as_slice()) {
            ("story.withClickSkip", []) => Some(Self::ClickSkip { enabled: None }),
            ("story.withClickSkip", [only])
                if unlabeled
                    && matches!(only.value, ValueExpr::Literal(LiteralValue::Bool(_))) =>
            {
                let ValueExpr::Literal(LiteralValue::Bool(b)) = only.value else {
                    unreachable!()
                };
                Some(Self::ClickSkip { enabled: Some(b) })
            }
            ("story.withInput", [only])
                if unlabeled && matches!(only.value, ValueExpr::InputPatch(_)) =>
            {
                let ValueExpr::InputPatch(patch) = only.value.clone() else {
                    unreachable!()
                };
                Some(Self::WithInput { patch })
            }
            ("ui.withRole", [role, screen]) if unlabeled => Some(Self::WithUiRole {
                role: role.value.clone(),
                screen: screen.value.clone(),
            }),
            _ => Some(Self::Custom { callee: name, args }),
        }
    }

    pub fn to_hks_header(&self) -> String {
        match self {
            Self::ClickSkip { enabled: None } => "story.withClickSkip()".into(),
            Self::ClickSkip { enabled: Some(b) } => format!("story.withClickSkip({b})"),
            Self::WithInput { patch } => {
                format!("story.withInput({})", format_input_patch_expr(patch))
            }
            Self::WithUiRole { role, screen } => {
                format!("ui.withRole({}, {})", role.to_hks(), screen.to_hks())
            }
            Self::Custom { callee, args } => format!(
                "{callee}({})",
                args.iter()
                    .map(CallArg::to_hks)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }
}
