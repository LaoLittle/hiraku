use hiraku_script::ast::BinaryOp;

use super::command_list::semantic::{
    LiteralValue, Operation, ProfileFallback, ProfileRead, SaveSlotQueryKind, SystemCommand,
    TypeSelection, ValueExpr,
};
use crate::model::authoring::ProfileValueKind;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConditionCombinator {
    All, // &&
    Any, // ||
}

impl ConditionCombinator {
    pub fn short_label(self) -> &'static str {
        match self {
            Self::All => "AND",
            Self::Any => "OR",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All (AND)",
            Self::Any => "Any (OR)",
        }
    }

    pub fn op_str(self) -> &'static str {
        match self {
            Self::All => "&&",
            Self::Any => "||",
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            Self::All => Self::Any,
            Self::Any => Self::All,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConditionOp {
    /// Standalone boolean expression (`flag` or `!flag`) — hides RHS in Inspector.
    Truthy,
    Eq,
    Ne,
    Gt,
    Ge,
    Lt,
    Le,
    /// Null check (`lhs == null`) — hides RHS in Inspector.
    IsNull,
    /// Non-null check (`lhs != null`) — hides RHS in Inspector.
    IsNotNull,
}

impl ConditionOp {
    pub const ALL: [Self; 9] = [
        Self::Truthy,
        Self::Eq,
        Self::Ne,
        Self::Gt,
        Self::Ge,
        Self::Lt,
        Self::Le,
        Self::IsNull,
        Self::IsNotNull,
    ];

    pub fn takes_rhs(self) -> bool {
        !matches!(self, Self::Truthy | Self::IsNull | Self::IsNotNull)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Truthy => "is true",
            Self::Eq => "==",
            Self::Ne => "!=",
            Self::Gt => ">",
            Self::Ge => ">=",
            Self::Lt => "<",
            Self::Le => "<=",
            Self::IsNull => "is null",
            Self::IsNotNull => "is not null",
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::Truthy => "",
            Self::Eq => "==",
            Self::Ne => "!=",
            Self::Gt => ">",
            Self::Ge => ">=",
            Self::Lt => "<",
            Self::Le => "<=",
            Self::IsNull => "==",
            Self::IsNotNull => "!=",
        }
    }

    pub fn from_binary(op: BinaryOp) -> Option<Self> {
        match op {
            BinaryOp::Equal => Some(Self::Eq),
            BinaryOp::NotEqual => Some(Self::Ne),
            BinaryOp::Greater => Some(Self::Gt),
            BinaryOp::GreaterEqual => Some(Self::Ge),
            BinaryOp::Less => Some(Self::Lt),
            BinaryOp::LessEqual => Some(Self::Le),
            _ => None,
        }
    }
}

/// Semantic source category of a condition operand in the Inspector rule builder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConditionOperandKind {
    StoryVariable,
    PersistentProfile,
    SaveSlotExists,
    DisplayPreference,
    ProjectFunction,
    Expression,
}

/// Snapshot of an atom as originally parsed so untouched clauses (`flag == false`, custom spacing)
/// round-trip verbatim when sibling atoms are edited.
#[derive(Clone, Debug)]
pub struct AtomOriginal {
    pub raw: String,
    pub negated: bool,
    pub lhs: String,
    pub op: ConditionOp,
    pub rhs: String,
}

#[derive(Clone, Debug)]
pub struct ConditionAtom {
    pub negated: bool,
    pub lhs: String,
    pub op: ConditionOp,
    pub rhs: String,
    pub lhs_expr: Option<ValueExpr>,
    pub rhs_expr: Option<ValueExpr>,
    pub original: Option<AtomOriginal>,
}

impl PartialEq for ConditionAtom {
    fn eq(&self, other: &Self) -> bool {
        self.negated == other.negated
            && self.lhs == other.lhs
            && self.op == other.op
            && self.rhs == other.rhs
    }
}

impl Eq for ConditionAtom {}

fn parse_inline_value(text: &str) -> ValueExpr {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return ValueExpr::RawExpr(String::new());
    }
    const PREFIX: &str = "let __cond_v = ";
    let wrapper = format!("{PREFIX}{trimmed}\n");
    if let Ok(program) = hiraku_script::parse_program(&wrapper)
        && let Some(hiraku_script::ast::Stmt::Let { value, .. }) = program.statements.first()
    {
        let ctx = super::command_list::semantic::SemanticContext::story("", None);
        return super::command_list::semantic::parse_value(&wrapper, value, Some(&ctx));
    }
    ValueExpr::RawExpr(trimmed.to_string())
}

impl ConditionAtom {
    pub fn from_values(
        negated: bool,
        lhs: ValueExpr,
        op: ConditionOp,
        rhs: Option<ValueExpr>,
    ) -> Self {
        let lhs_str = lhs.to_hks();
        let rhs_str = rhs
            .as_ref()
            .filter(|_| op.takes_rhs())
            .map(ValueExpr::to_hks)
            .unwrap_or_default();
        Self {
            negated,
            lhs: lhs_str,
            op,
            rhs: rhs_str,
            lhs_expr: Some(lhs),
            rhs_expr: rhs.filter(|_| op.takes_rhs()),
            original: None,
        }
    }

    /// Quick condition atom checking whether screen effects are enabled in user preferences.
    pub fn screen_effects() -> Self {
        Self::from_values(
            false,
            ValueExpr::InlineCall(Box::new(Operation::System(SystemCommand::ScreenEffects))),
            ConditionOp::Truthy,
            None,
        )
    }

    /// Quick condition atom checking whether a named save slot exists (`storage.exists("slot")`).
    pub fn storage_exists(slot: &str) -> Self {
        Self::from_values(
            false,
            ValueExpr::SaveSlotQuery {
                kind: SaveSlotQueryKind::Exists,
                slot: Box::new(ValueExpr::string(slot)),
            },
            ConditionOp::Truthy,
            None,
        )
    }

    /// Quick condition atom reading a persistent boolean profile key (`profile.read<Bool>(key) ?: fallback`).
    pub fn profile_flag(key: &str, fallback: bool) -> Self {
        Self::from_values(
            false,
            ValueExpr::ProfileRead(ProfileRead::new(
                key,
                TypeSelection::Explicit(ProfileValueKind::Bool),
                ProfileFallback::Literal(LiteralValue::Bool(fallback)),
            )),
            ConditionOp::Truthy,
            None,
        )
    }

    /// True if none of `negated`, `lhs`, `op`, or `rhs` changed since parsing.
    pub fn is_untouched(&self) -> bool {
        self.original.as_ref().is_some_and(|o| {
            o.negated == self.negated
                && o.lhs == self.lhs
                && o.op == self.op
                && o.rhs == self.rhs
        })
    }

    /// Resolved semantic [`ValueExpr`] for `lhs` (re-parsing if `lhs` was edited as raw text).
    pub fn lhs_value(&self) -> ValueExpr {
        let trimmed = self.lhs.trim();
        if trimmed.is_empty() {
            return ValueExpr::Variable("flag".into());
        }
        if let Some(expr) = &self.lhs_expr
            && expr.to_hks() == trimmed
        {
            return expr.clone();
        }
        parse_inline_value(trimmed)
    }

    /// Resolved semantic [`ValueExpr`] for `rhs` when `self.op.takes_rhs()`.
    pub fn rhs_value(&self) -> Option<ValueExpr> {
        if !self.op.takes_rhs() {
            return None;
        }
        let trimmed = self.rhs.trim();
        if trimmed.is_empty() {
            return Some(ValueExpr::Literal(LiteralValue::Int("0".into())));
        }
        if let Some(expr) = &self.rhs_expr
            && expr.to_hks() == trimmed
        {
            return Some(expr.clone());
        }
        Some(parse_inline_value(trimmed))
    }

    pub fn set_lhs_value(&mut self, value: ValueExpr) {
        self.lhs = value.to_hks();
        self.lhs_expr = Some(value);
        self.original = None;
    }

    pub fn set_rhs_value(&mut self, value: Option<ValueExpr>) {
        match value {
            Some(v) if self.op.takes_rhs() => {
                self.rhs = v.to_hks();
                self.rhs_expr = Some(v);
            }
            _ => {
                self.rhs.clear();
                self.rhs_expr = None;
            }
        }
        self.original = None;
    }

    pub fn operand_kind(&self) -> ConditionOperandKind {
        match self.lhs_value() {
            ValueExpr::Variable(_) => ConditionOperandKind::StoryVariable,
            ValueExpr::ProfileRead(_) => ConditionOperandKind::PersistentProfile,
            ValueExpr::SaveSlotQuery {
                kind: SaveSlotQueryKind::Exists,
                ..
            } => ConditionOperandKind::SaveSlotExists,
            ValueExpr::InlineCall(op) => match *op {
                Operation::System(SystemCommand::ScreenEffects) => {
                    ConditionOperandKind::DisplayPreference
                }
                Operation::ProjectFn(_) | Operation::Dynamic(_) => {
                    ConditionOperandKind::ProjectFunction
                }
                _ => ConditionOperandKind::Expression,
            },
            _ => ConditionOperandKind::Expression,
        }
    }
}

/// Builtin boolean query quick-picks surfaced in the Condition Builder and Variable Inspector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuiltinConditionQuery {
    pub label: &'static str,
    pub expr: &'static str,
    pub description: &'static str,
}

pub const BUILTIN_CONDITION_QUERIES: &[BuiltinConditionQuery] = &[
    BuiltinConditionQuery {
        label: "Screen Effects",
        expr: "display.screenEffects()",
        description: "True when player preferences allow screen effects.",
    },
    BuiltinConditionQuery {
        label: "Save Exists",
        expr: "storage.exists(\"continue\")",
        description: "True when the named save slot exists.",
    },
    BuiltinConditionQuery {
        label: "Profile Flag",
        expr: "profile.read<Bool>(\"cleared\") ?: false",
        description: "Reads a persistent boolean profile flag with fallback.",
    },
];

impl Default for ConditionAtom {
    fn default() -> Self {
        Self {
            negated: false,
            lhs: "flag".to_string(),
            op: ConditionOp::Truthy,
            rhs: String::new(),
            lhs_expr: Some(ValueExpr::Variable("flag".into())),
            rhs_expr: None,
            original: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConditionNode {
    Atom(ConditionAtom),
    /// Recursive `AND` / `OR` container holding any mix of atoms, nested sub-containers, or raw expressions.
    Group {
        combinator: ConditionCombinator,
        negated: bool,
        children: Vec<ConditionNode>,
    },
    /// Complex sub-expression preserved losslessly as an `fx` leaf.
    Raw(String),
}

impl ConditionNode {
    pub fn is_group(&self) -> bool {
        matches!(self, Self::Group { .. })
    }

    /// Returns `true` if this node produces at least one real `.hks` boolean clause.
    /// Empty draft containers return `false` so they never pollute serialized `.hks`.
    pub fn has_effective_clause(&self) -> bool {
        match self {
            Self::Atom(_) => true,
            Self::Raw(r) => !r.trim().is_empty(),
            Self::Group { children, .. } => children.iter().any(Self::has_effective_clause),
        }
    }

    pub fn node(&self, path: &[usize]) -> Option<&ConditionNode> {
        let Some((&first, rest)) = path.split_first() else {
            return Some(self);
        };
        match self {
            Self::Group { children, .. } => children.get(first)?.node(rest),
            _ => None,
        }
    }

    pub fn node_mut(&mut self, path: &[usize]) -> Option<&mut ConditionNode> {
        let Some((&first, rest)) = path.split_first() else {
            return Some(self);
        };
        match self {
            Self::Group { children, .. } => children.get_mut(first)?.node_mut(rest),
            _ => None,
        }
    }

    /// Unwraps the root container if it has collapsed to a single child (pushing root negation
    /// onto that child when possible), while preserving nested draft containers untouched.
    fn simplify_root_only(&mut self) {
        if let Self::Group {
            negated, children, ..
        } = self
            && children.len() == 1
        {
            if !*negated {
                *self = children.remove(0);
            } else {
                match children.first_mut() {
                    Some(Self::Atom(a)) => {
                        a.negated = !a.negated;
                        a.original = None;
                        *self = children.remove(0);
                    }
                    Some(Self::Group {
                        negated: child_neg, ..
                    }) => {
                        *child_neg = !*child_neg;
                        *self = children.remove(0);
                    }
                    _ => {}
                }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConditionTree {
    pub root: ConditionNode,
}

impl Default for ConditionTree {
    fn default() -> Self {
        Self {
            root: ConditionNode::Atom(ConditionAtom::default()),
        }
    }
}

impl ConditionTree {
    pub fn node(&self, path: &[usize]) -> Option<&ConditionNode> {
        self.root.node(path)
    }

    pub fn node_mut(&mut self, path: &[usize]) -> Option<&mut ConditionNode> {
        self.root.node_mut(path)
    }

    pub fn toggle_combinator(&mut self, path: &[usize]) -> bool {
        if let Some(ConditionNode::Group { combinator, .. }) = self.node_mut(path) {
            *combinator = combinator.toggle();
            return true;
        }
        false
    }

    pub fn toggle_negated(&mut self, path: &[usize]) -> bool {
        match self.node_mut(path) {
            Some(ConditionNode::Atom(a)) => {
                a.negated = !a.negated;
                true
            }
            Some(ConditionNode::Group { negated, .. }) => {
                *negated = !*negated;
                true
            }
            _ => false,
        }
    }

    /// Appends `new_node` inside the container at `parent_path`. If `parent_path` points to a
    /// leaf (`Atom` / `Raw`), automatically wraps that leaf and `new_node` into a new container
    /// with `promote_combinator`.
    pub fn add_child(
        &mut self,
        parent_path: &[usize],
        new_node: ConditionNode,
        promote_combinator: ConditionCombinator,
    ) -> bool {
        let Some(target) = self.node_mut(parent_path) else {
            return false;
        };
        match target {
            ConditionNode::Group { children, .. } => {
                children.push(new_node);
                true
            }
            other => {
                let existing = std::mem::replace(other, ConditionNode::Raw(String::new()));
                *other = ConditionNode::Group {
                    combinator: promote_combinator,
                    negated: false,
                    children: vec![existing, new_node],
                };
                true
            }
        }
    }

    /// Wraps the node at `path` in a new `AND` / `OR` container (plus a default sibling atom
    /// if desired by passing `add_sibling = true`).
    pub fn wrap_in_group(
        &mut self,
        path: &[usize],
        combinator: ConditionCombinator,
        add_sibling: bool,
    ) -> bool {
        let Some(target) = self.node_mut(path) else {
            return false;
        };
        let existing = std::mem::replace(target, ConditionNode::Raw(String::new()));
        let mut children = vec![existing];
        if add_sibling {
            children.push(ConditionNode::Atom(ConditionAtom::default()));
        }
        *target = ConditionNode::Group {
            combinator,
            negated: false,
            children,
        };
        true
    }

    /// Removes the node at `path`. Keeps nested draft containers alive even if they become empty
    /// (they can be removed directly via their own delete button), while unwrapping a root container
    /// that drops down to 1 child.
    pub fn remove_node(&mut self, path: &[usize]) -> bool {
        let Some((&last_idx, parent_path)) = path.split_last() else {
            return false;
        };
        let Some(ConditionNode::Group { children, .. }) = self.node_mut(parent_path) else {
            return false;
        };
        if last_idx >= children.len() {
            return false;
        }
        // Keep at least 1 clause in the whole condition tree.
        if parent_path.is_empty() && children.len() <= 1 {
            return false;
        }
        children.remove(last_idx);
        if parent_path.is_empty() {
            self.root.simplify_root_only();
        }
        true
    }

    /// Moves the node at `src_path` into the container at `dst_parent_path` at `dst_index`
    /// (`None` appends to the end of that container). Prevents cycles (moving a group into itself
    /// or one of its descendants) and simplifies any empty/redundant source containers.
    pub fn move_node(
        &mut self,
        src_path: &[usize],
        dst_parent_path: &[usize],
        dst_index: Option<usize>,
    ) -> bool {
        if src_path.is_empty() {
            return false;
        }
        // Prevent dragging a container into itself or any of its descendants.
        if dst_parent_path.starts_with(src_path) {
            return false;
        }
        let (&src_idx, src_parent_path) = src_path.split_last().unwrap();

        // No-op check when reordering inside the exact same container.
        if src_parent_path == dst_parent_path {
            let Some(ConditionNode::Group { children, .. }) = self.node_mut(src_parent_path) else {
                return false;
            };
            if src_idx >= children.len() {
                return false;
            }
            let raw_dst = dst_index.unwrap_or(children.len()).min(children.len());
            if raw_dst == src_idx || raw_dst == src_idx + 1 {
                return false;
            }
            let item = children.remove(src_idx);
            let insert_at = if raw_dst > src_idx {
                raw_dst - 1
            } else {
                raw_dst
            };
            children.insert(insert_at.min(children.len()), item);
            return true;
        }

        // Verify destination is a valid container before mutating.
        if !matches!(self.node(dst_parent_path), Some(ConditionNode::Group { .. })) {
            return false;
        }

        // Adjust destination path indices if `src` is a sibling strictly before an ancestor of `dst`.
        let mut adjusted_dst_parent = dst_parent_path.to_vec();
        if adjusted_dst_parent.len() > src_parent_path.len()
            && adjusted_dst_parent[..src_parent_path.len()] == *src_parent_path
            && adjusted_dst_parent[src_parent_path.len()] > src_idx
        {
            adjusted_dst_parent[src_parent_path.len()] -= 1;
        }

        // Extract `src` from its parent container.
        let extracted = {
            let Some(ConditionNode::Group { children, .. }) = self.node_mut(src_parent_path) else {
                return false;
            };
            if src_idx >= children.len() {
                return false;
            }
            children.remove(src_idx)
        };

        // Insert into the adjusted destination container.
        if let Some(ConditionNode::Group { children, .. }) = self.node_mut(&adjusted_dst_parent) {
            let idx = dst_index.unwrap_or(children.len()).min(children.len());
            children.insert(idx, extracted);
        } else {
            return false;
        }

        if src_parent_path.is_empty() {
            self.root.simplify_root_only();
        }
        true
    }
}

/// Source mode for any typed value input slot in the Inspector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueSourceMode {
    Literal,
    Variable,
    FunctionCall,
    Expression,
}

impl ValueSourceMode {
    pub const ALL: [Self; 4] = [
        Self::Literal,
        Self::Variable,
        Self::FunctionCall,
        Self::Expression,
    ];

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Literal => "Val",
            Self::Variable => "Var",
            Self::FunctionCall => "Fn",
            Self::Expression => "fx",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointKind {
    Pos,
    Rel,
}

impl PointKind {
    pub fn prefix(self) -> &'static str {
        match self {
            Self::Pos => ".pos",
            Self::Rel => ".rel",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DurationUnit {
    Ms,
    Sec,
}

impl DurationUnit {
    pub fn suffix(self) -> &'static str {
        match self {
            Self::Ms => "ms",
            Self::Sec => "s",
        }
    }
}
