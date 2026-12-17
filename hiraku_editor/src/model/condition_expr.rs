//! Visual Boolean Condition Tree & typed value expression helpers for Inspector forms.
//!
//! Parses real `hiraku_script::ast::Expr` into an arbitrarily nested visual `AND` / `OR`
//! container tree with per-container & per-atom `NOT` toggles, semantic operators (`is true`,
//! `==`, `!=`, `>`, `>=`, `<`, `<=`, `is null`, `is not null`), drag-and-drop reparenting,
//! and lossless serialization back to `.hks`, plus typed parsers for coordinates and durations.

use hiraku_script::ast::{BinaryOp, Expr, ExprKind, Stmt};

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConditionAtom {
    pub negated: bool,
    pub lhs: String,
    pub op: ConditionOp,
    pub rhs: String,
}

impl ConditionAtom {
    /// Quick condition atom checking whether screen effects are enabled in user preferences.
    pub fn screen_effects() -> Self {
        Self {
            negated: false,
            lhs: "display.screenEffects()".to_string(),
            op: ConditionOp::Truthy,
            rhs: String::new(),
        }
    }

    /// Quick condition atom checking whether a named save slot exists (`storage.exists("slot")`).
    pub fn storage_exists(slot: &str) -> Self {
        let escaped = super::command_list::escape_hks_string(slot);
        Self {
            negated: false,
            lhs: format!("storage.exists(\"{escaped}\")"),
            op: ConditionOp::Truthy,
            rhs: String::new(),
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

/// Strips redundant matching outer parentheses `( ... )` while respecting string literals
/// and nested parentheses (so `(a) && (b)` is preserved untouched, while `(true)` becomes `true`).
fn strip_outer_parens(mut s: &str) -> &str {
    loop {
        let trimmed = s.trim();
        let bytes = trimmed.as_bytes();
        if bytes.len() < 2 || bytes[0] != b'(' || bytes[bytes.len() - 1] != b')' {
            return trimmed;
        }
        let mut depth = 0i32;
        let mut in_str = false;
        let mut escaped = false;
        let mut wraps_entire = true;
        for (i, &b) in bytes.iter().enumerate() {
            if in_str {
                if escaped {
                    escaped = false;
                } else if b == b'\\' {
                    escaped = true;
                } else if b == b'"' {
                    in_str = false;
                }
                continue;
            }
            match b {
                b'"' => in_str = true,
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 && i + 1 < bytes.len() {
                        wraps_entire = false;
                        break;
                    }
                }
                _ => {}
            }
        }
        if wraps_entire && depth == 0 {
            s = &trimmed[1..trimmed.len() - 1];
        } else {
            return trimmed;
        }
    }
}

fn slice_expr(wrapper: &str, expr: &Expr) -> String {
    let raw = wrapper
        .get(expr.span.start..expr.span.end)
        .unwrap_or("")
        .trim();
    strip_outer_parens(raw).to_string()
}

fn unwrap_parens(expr: &Expr) -> &Expr {
    expr
}

fn try_parse_atom(wrapper: &str, expr: &Expr) -> Option<ConditionAtom> {
    let expr = unwrap_parens(expr);
    if let ExprKind::Not(operand) = &expr.kind {
        let inner = unwrap_parens(operand);
        if matches!(
            &inner.kind,
            ExprKind::Binary {
                op: BinaryOp::And | BinaryOp::Or,
                ..
            }
        ) {
            return None;
        }
        if let ExprKind::Not(double_inner) = &inner.kind {
            if let Some(atom) = try_parse_atom(wrapper, double_inner) {
                return Some(atom);
            }
        }
        if let ExprKind::Binary { op, left, right } = &inner.kind
            && let Some(cop) = ConditionOp::from_binary(*op)
        {
            let rhs_str = slice_expr(wrapper, right);
            if cop == ConditionOp::Eq && rhs_str == "true" {
                return Some(ConditionAtom {
                    negated: true,
                    lhs: slice_expr(wrapper, left),
                    op: ConditionOp::Truthy,
                    rhs: String::new(),
                });
            }
            if cop == ConditionOp::Eq && rhs_str == "false" {
                return Some(ConditionAtom {
                    negated: false,
                    lhs: slice_expr(wrapper, left),
                    op: ConditionOp::Truthy,
                    rhs: String::new(),
                });
            }
            if rhs_str == "null" && matches!(cop, ConditionOp::Eq | ConditionOp::Ne) {
                return Some(ConditionAtom {
                    negated: true,
                    lhs: slice_expr(wrapper, left),
                    op: if cop == ConditionOp::Eq {
                        ConditionOp::IsNull
                    } else {
                        ConditionOp::IsNotNull
                    },
                    rhs: String::new(),
                });
            }
            return Some(ConditionAtom {
                negated: true,
                lhs: slice_expr(wrapper, left),
                op: cop,
                rhs: rhs_str,
            });
        }
        return Some(ConditionAtom {
            negated: true,
            lhs: slice_expr(wrapper, inner),
            op: ConditionOp::Truthy,
            rhs: String::new(),
        });
    }

    if let ExprKind::Binary { op, left, right } = &expr.kind {
        if matches!(op, BinaryOp::And | BinaryOp::Or) {
            return None;
        }
        if let Some(cop) = ConditionOp::from_binary(*op) {
            let rhs_str = slice_expr(wrapper, right);
            if cop == ConditionOp::Eq && rhs_str == "true" {
                return Some(ConditionAtom {
                    negated: false,
                    lhs: slice_expr(wrapper, left),
                    op: ConditionOp::Truthy,
                    rhs: String::new(),
                });
            }
            if cop == ConditionOp::Eq && rhs_str == "false" {
                return Some(ConditionAtom {
                    negated: true,
                    lhs: slice_expr(wrapper, left),
                    op: ConditionOp::Truthy,
                    rhs: String::new(),
                });
            }
            if cop == ConditionOp::Eq && rhs_str == "null" {
                return Some(ConditionAtom {
                    negated: false,
                    lhs: slice_expr(wrapper, left),
                    op: ConditionOp::IsNull,
                    rhs: String::new(),
                });
            }
            if cop == ConditionOp::Ne && rhs_str == "null" {
                return Some(ConditionAtom {
                    negated: false,
                    lhs: slice_expr(wrapper, left),
                    op: ConditionOp::IsNotNull,
                    rhs: String::new(),
                });
            }
            return Some(ConditionAtom {
                negated: false,
                lhs: slice_expr(wrapper, left),
                op: cop,
                rhs: rhs_str,
            });
        }
    }

    if matches!(
        &expr.kind,
        ExprKind::Ident(_)
            | ExprKind::Member { .. }
            | ExprKind::Call { .. }
            | ExprKind::Bool(_)
            | ExprKind::ModuleRef { .. }
            | ExprKind::Elvis { .. }
    ) {
        return Some(ConditionAtom {
            negated: false,
            lhs: slice_expr(wrapper, expr),
            op: ConditionOp::Truthy,
            rhs: String::new(),
        });
    }

    None
}

fn flatten_logical<'a>(expr: &'a Expr, op: BinaryOp, out: &mut Vec<&'a Expr>) {
    let expr = unwrap_parens(expr);
    if let ExprKind::Binary {
        op: inner_op,
        left,
        right,
    } = &expr.kind
        && *inner_op == op
    {
        flatten_logical(left, op, out);
        flatten_logical(right, op, out);
        return;
    }
    out.push(expr);
}

fn parse_condition_node(wrapper: &str, expr: &Expr) -> ConditionNode {
    let expr = unwrap_parens(expr);
    // Negated logical group: `!(a && b)` or `!(a || b)`
    if let ExprKind::Not(operand) = &expr.kind {
        let inner = unwrap_parens(operand);
        if let ExprKind::Binary { op, .. } = &inner.kind
            && matches!(op, BinaryOp::And | BinaryOp::Or)
        {
            let combinator = if *op == BinaryOp::And {
                ConditionCombinator::All
            } else {
                ConditionCombinator::Any
            };
            let mut parts = Vec::new();
            flatten_logical(inner, *op, &mut parts);
            let children = parts
                .into_iter()
                .map(|p| parse_condition_node(wrapper, p))
                .collect();
            return ConditionNode::Group {
                combinator,
                negated: true,
                children,
            };
        }
    }

    if let ExprKind::Binary { op, .. } = &expr.kind
        && matches!(op, BinaryOp::And | BinaryOp::Or)
    {
        let combinator = if *op == BinaryOp::And {
            ConditionCombinator::All
        } else {
            ConditionCombinator::Any
        };
        let mut parts = Vec::new();
        flatten_logical(expr, *op, &mut parts);
        let children = parts
            .into_iter()
            .map(|p| parse_condition_node(wrapper, p))
            .collect();
        return ConditionNode::Group {
            combinator,
            negated: false,
            children,
        };
    }

    try_parse_atom(wrapper, expr)
        .map(ConditionNode::Atom)
        .unwrap_or_else(|| ConditionNode::Raw(slice_expr(wrapper, expr)))
}

/// Parses an `.hks` boolean expression into a recursive [`ConditionTree`].
/// Returns `None` if the expression fails to parse cleanly as an `.hks` expression.
pub fn parse_condition_tree(expr_src: &str) -> Option<ConditionTree> {
    let trimmed = expr_src.trim();
    if trimmed.is_empty() {
        return Some(ConditionTree::default());
    }
    let wrapper = format!("if {trimmed} {{}}\n");
    let program = hiraku_script::parse_program(&wrapper).ok()?;
    let Stmt::If { condition, .. } = program.statements.first()? else {
        return None;
    };
    Some(ConditionTree {
        root: parse_condition_node(&wrapper, condition),
    })
}

fn serialize_atom(atom: &ConditionAtom, in_compound: bool) -> String {
    let raw_lhs = strip_outer_parens(atom.lhs.trim());
    let lhs = if raw_lhs.is_empty() { "flag" } else { raw_lhs };
    let lhs_has_elvis = lhs.contains("?:");
    match atom.op {
        ConditionOp::Truthy => {
            if atom.negated {
                if lhs.contains(' ') {
                    format!("!({lhs})")
                } else {
                    format!("!{lhs}")
                }
            } else if in_compound && lhs_has_elvis {
                format!("({lhs})")
            } else {
                lhs.to_string()
            }
        }
        ConditionOp::IsNull | ConditionOp::IsNotNull => {
            let lhs_fmt = if lhs_has_elvis {
                format!("({lhs})")
            } else {
                lhs.to_string()
            };
            let core = format!("{lhs_fmt} {} null", atom.op.code());
            if atom.negated {
                format!("!({core})")
            } else {
                core
            }
        }
        op => {
            let rhs = if atom.rhs.trim().is_empty() {
                "0"
            } else {
                atom.rhs.trim()
            };
            let lhs_fmt = if lhs_has_elvis {
                format!("({lhs})")
            } else {
                lhs.to_string()
            };
            let core = format!("{lhs_fmt} {} {rhs}", op.code());
            if atom.negated {
                format!("!({core})")
            } else {
                core
            }
        }
    }
}

fn serialize_node_opt(node: &ConditionNode, parent_compound: bool) -> Option<String> {
    match node {
        ConditionNode::Atom(atom) => Some(serialize_atom(atom, parent_compound)),
        ConditionNode::Group {
            combinator,
            negated,
            children,
        } => {
            let effective: Vec<&ConditionNode> = children
                .iter()
                .filter(|c| c.has_effective_clause())
                .collect();
            if effective.is_empty() {
                return None;
            }
            if effective.len() == 1 {
                let only = effective[0];
                if *negated {
                    if let ConditionNode::Atom(a) = only {
                        let mut flipped = a.clone();
                        flipped.negated = !flipped.negated;
                        return Some(serialize_atom(&flipped, parent_compound));
                    }
                    let inner = serialize_node_opt(only, false)?;
                    return Some(format!("!({inner})"));
                }
                return serialize_node_opt(only, parent_compound);
            }
            let joiner = format!(" {} ", combinator.op_str());
            let parts: Vec<String> = effective
                .into_iter()
                .filter_map(|c| serialize_node_opt(c, true))
                .collect();
            if parts.is_empty() {
                return None;
            }
            let is_multi = parts.len() > 1;
            let inner = parts.join(&joiner);
            if *negated {
                Some(format!("!({inner})"))
            } else if parent_compound && is_multi {
                Some(format!("({inner})"))
            } else {
                Some(inner)
            }
        }
        ConditionNode::Raw(raw) => {
            let r = raw.trim();
            if r.is_empty() {
                None
            } else if parent_compound && (r.contains("||") || r.contains("&&")) {
                Some(format!("({r})"))
            } else {
                Some(r.to_string())
            }
        }
    }
}

/// Serializes a visual [`ConditionTree`] back into clean `.hks` boolean syntax.
/// Empty temporary draft containers are automatically omitted so `.hks` output stays valid.
pub fn serialize_condition_tree(tree: &ConditionTree) -> String {
    serialize_node_opt(&tree.root, false).unwrap_or_else(|| "true".to_string())
}

fn humanize_node(node: &ConditionNode, parent_compound: bool) -> String {
    match node {
        ConditionNode::Atom(a) => match a.op {
            ConditionOp::Truthy => {
                if a.negated {
                    format!("not {}", a.lhs)
                } else {
                    a.lhs.clone()
                }
            }
            ConditionOp::IsNull => {
                if a.negated {
                    format!("{} is not null", a.lhs)
                } else {
                    format!("{} is null", a.lhs)
                }
            }
            ConditionOp::IsNotNull => {
                if a.negated {
                    format!("{} is null", a.lhs)
                } else {
                    format!("{} is not null", a.lhs)
                }
            }
            op => {
                let core = format!("{} {} {}", a.lhs, op.code(), a.rhs);
                if a.negated {
                    format!("not ({core})")
                } else {
                    core
                }
            }
        },
        ConditionNode::Group {
            combinator,
            negated,
            children,
        } => {
            if children.is_empty() {
                return if *negated { "not true" } else { "true" }.to_string();
            }
            let j = if *combinator == ConditionCombinator::All {
                " and "
            } else {
                " or "
            };
            let is_multi = children.len() > 1;
            let inner = children
                .iter()
                .map(|c| humanize_node(c, is_multi))
                .collect::<Vec<_>>()
                .join(j);
            if *negated {
                format!("not ({inner})")
            } else if parent_compound && is_multi {
                format!("({inner})")
            } else {
                inner
            }
        }
        ConditionNode::Raw(r) => r.clone(),
    }
}

/// Human-readable summary for Command List rows (`When flag is true`, `When score >= 3 and seen`).
pub fn humanize_condition(expr_src: &str) -> String {
    let Some(tree) = parse_condition_tree(expr_src) else {
        return expr_src.trim().to_string();
    };
    humanize_node(&tree.root, false)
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

/// Classifies an argument expression into Literal / Variable / FunctionCall / Expression.
pub fn classify_value_expr(expr_src: &str) -> ValueSourceMode {
    let t = expr_src.trim();
    if t.is_empty() {
        return ValueSourceMode::Literal;
    }
    let wrapper = format!("let _v = {t}\n");
    let Ok(program) = hiraku_script::parse_program(&wrapper) else {
        return ValueSourceMode::Expression;
    };
    let Some(Stmt::Let { value, .. }) = program.statements.first() else {
        return ValueSourceMode::Expression;
    };
    match &unwrap_parens(value).kind {
        ExprKind::String { .. }
        | ExprKind::Integer(_)
        | ExprKind::Number { .. }
        | ExprKind::Bool(_)
        | ExprKind::Duration(_)
        | ExprKind::Null
        | ExprKind::Symbol(_)
        | ExprKind::ModuleRef { .. }
        | ExprKind::ModuleValue(_) => ValueSourceMode::Literal,
        ExprKind::UnaryMinus(operand)
            if matches!(
                unwrap_parens(operand).kind,
                ExprKind::Integer(_) | ExprKind::Number { .. } | ExprKind::Duration(_)
            ) =>
        {
            ValueSourceMode::Literal
        }
        ExprKind::Ident(_) => ValueSourceMode::Variable,
        ExprKind::Member { object, .. } => {
            if matches!(unwrap_parens(object).kind, ExprKind::ModuleRef { .. }) {
                ValueSourceMode::Literal
            } else {
                ValueSourceMode::Variable
            }
        }
        ExprKind::Call { callee, .. } => {
            if matches!(unwrap_parens(callee).kind, ExprKind::Symbol(_)) {
                ValueSourceMode::Literal
            } else {
                ValueSourceMode::FunctionCall
            }
        }
        _ => ValueSourceMode::Expression,
    }
}

/// Parses a direct function call expression (`foo(a, b)` or `@mod.foo(a, b)`) into `(callee, args)`.
pub fn parse_inline_call_expr(expr_src: &str) -> Option<(String, Vec<String>)> {
    let t = expr_src.trim();
    let wrapper = format!("let _v = {t}\n");
    let program = hiraku_script::parse_program(&wrapper).ok()?;
    let Stmt::Let { value, .. } = program.statements.first()? else {
        return None;
    };
    let ExprKind::Call {
        callee,
        arguments,
        trailing_block: None,
        ..
    } = &unwrap_parens(value).kind
    else {
        return None;
    };
    let name = slice_expr(&wrapper, callee);
    if name.is_empty() || name.starts_with('.') {
        return None;
    }
    let args = arguments
        .iter()
        .map(|a| slice_expr(&wrapper, &a.value))
        .collect();
    Some((name, args))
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

/// Parses `.pos(x, y)` or `.rel(x, y)` into `(PointKind, x_str, y_str)`.
pub fn parse_point_expr(expr_src: &str) -> Option<(PointKind, String, String)> {
    let t = expr_src.trim();
    let (kind, rest) = if let Some(r) = t.strip_prefix(".pos(") {
        (PointKind::Pos, r)
    } else if let Some(r) = t.strip_prefix(".rel(") {
        (PointKind::Rel, r)
    } else {
        return None;
    };
    let inner = rest.strip_suffix(')')?;
    let mut parts = inner.split(',');
    let x = parts.next()?.trim().to_string();
    let y = parts.next()?.trim().to_string();
    if parts.next().is_some() {
        return None;
    }
    Some((kind, x, y))
}

pub fn format_point_expr(kind: PointKind, x: &str, y: &str) -> String {
    let xs = if x.trim().is_empty() { "0" } else { x.trim() };
    let ys = if y.trim().is_empty() { "0" } else { y.trim() };
    format!("{}({xs}, {ys})", kind.prefix())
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

/// Parses `500ms` or `1.5s` into `(numeric_str, DurationUnit)`.
pub fn parse_duration_expr(expr_src: &str) -> Option<(String, DurationUnit)> {
    let t = expr_src.trim();
    if let Some(num) = t.strip_suffix("ms") {
        let n = num.trim();
        if !n.is_empty() && n.parse::<f64>().is_ok() {
            return Some((n.to_string(), DurationUnit::Ms));
        }
    } else if let Some(num) = t.strip_suffix('s') {
        let n = num.trim();
        if !n.is_empty() && n.parse::<f64>().is_ok() {
            return Some((n.to_string(), DurationUnit::Sec));
        }
    }
    None
}

pub fn format_duration_expr(num: &str, unit: DurationUnit) -> String {
    let n = if num.trim().is_empty() { "0" } else { num.trim() };
    format!("{n}{}", unit.suffix())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn condition_tree_roundtrips_atoms_groups_and_negations() {
        let tree = parse_condition_tree("(seen && score >= 3) || !locked").expect("parse");
        let ConditionNode::Group {
            combinator,
            negated,
            children,
        } = &tree.root
        else {
            panic!("expected root Group");
        };
        assert_eq!(*combinator, ConditionCombinator::Any);
        assert!(!negated);
        assert_eq!(children.len(), 2);
        assert!(matches!(
            &children[0],
            ConditionNode::Group {
                combinator: ConditionCombinator::All,
                negated: false,
                children: sub,
            } if sub.len() == 2
                && matches!(&sub[0], ConditionNode::Atom(a) if a.lhs == "seen")
                && matches!(&sub[1], ConditionNode::Atom(a) if a.op == ConditionOp::Ge)
        ));
        assert!(matches!(
            &children[1],
            ConditionNode::Atom(a) if a.negated && a.lhs == "locked" && a.op == ConditionOp::Truthy
        ));
        assert_eq!(
            serialize_condition_tree(&tree),
            "(seen && score >= 3) || !locked"
        );
    }

    #[test]
    fn condition_tree_supports_arbitrary_nesting_negated_groups_null_ops_and_drag_moves() {
        // 1. Deep nesting + negated group + null checks round-trip cleanly.
        let src = "a && (b || !(c && d != null))";
        let mut tree = parse_condition_tree(src).expect("parse deep tree");
        assert_eq!(serialize_condition_tree(&tree), src);
        assert!(matches!(
            tree.node(&[1, 1]),
            Some(ConditionNode::Group {
                combinator: ConditionCombinator::All,
                negated: true,
                children,
            }) if children.len() == 2
                && matches!(&children[1], ConditionNode::Atom(a) if a.lhs == "d" && a.op == ConditionOp::IsNotNull)
        ));

        // 2. Cycle prevention: cannot drag an ancestor group into its own descendant.
        assert!(!tree.move_node(&[1], &[1, 1], None));
        assert!(!tree.move_node(&[1], &[1], None));

        // 3. Cross-container drag: move `c` from `!(c && d != null)` into root `AND` at index 0.
        assert!(tree.move_node(&[1, 1, 0], &[], Some(0)));
        assert_eq!(serialize_condition_tree(&tree), "c && a && (b || !(d != null))");

        // 4. Same-container reorder: move `c` (index 0) after `a` (index 2).
        assert!(tree.move_node(&[0], &[], Some(2)));
        assert_eq!(serialize_condition_tree(&tree), "a && c && (b || !(d != null))");

        // 5. Single-atom auto-promotion & auto-unwrap.
        let mut single = parse_condition_tree("ready").expect("single atom");
        assert!(matches!(single.root, ConditionNode::Atom(_)));
        assert!(single.add_child(
            &[],
            ConditionNode::Atom(ConditionAtom {
                lhs: "ok".into(),
                ..Default::default()
            }),
            ConditionCombinator::Any,
        ));
        assert_eq!(serialize_condition_tree(&single), "ready || ok");
        assert!(single.remove_node(&[1]));
        assert!(matches!(single.root, ConditionNode::Atom(ref a) if a.lhs == "ready"));
        assert_eq!(serialize_condition_tree(&single), "ready");
    }

    #[test]
    fn normalizes_bool_equality_and_classifies_value_sources() {
        let tree = parse_condition_tree("flag == false && hasKey(\"a\")").expect("parse");
        assert_eq!(serialize_condition_tree(&tree), "!flag && hasKey(\"a\")");
        assert_eq!(classify_value_expr("\"hello\""), ValueSourceMode::Literal);
        assert_eq!(classify_value_expr("500ms"), ValueSourceMode::Literal);
        assert_eq!(classify_value_expr(".center"), ValueSourceMode::Literal);
        assert_eq!(classify_value_expr("score"), ValueSourceMode::Variable);
        assert_eq!(
            classify_value_expr("hasFlag(\"a\")"),
            ValueSourceMode::FunctionCall
        );
        assert_eq!(
            classify_value_expr("a + b * 2"),
            ValueSourceMode::Expression
        );
        assert_eq!(
            parse_inline_call_expr("clamp(score, 0, 10)"),
            Some(("clamp".into(), vec!["score".into(), "0".into(), "10".into()]))
        );
        assert_eq!(
            parse_point_expr(".pos(502, -585)"),
            Some((PointKind::Pos, "502".into(), "-585".into()))
        );
        assert_eq!(
            parse_duration_expr("250ms"),
            Some(("250".into(), DurationUnit::Ms))
        );
    }

    #[test]
    fn condition_tree_roundtrips_profile_read_elvis_and_module_globals() {
        let tree = parse_condition_tree(
            "route.trust >= 2 && (profile.read<Bool>(\"end_true\") ?: false)",
        )
        .expect("parse profile elvis condition");
        let ConditionNode::Group {
            combinator,
            children,
            ..
        } = &tree.root
        else {
            panic!("expected root Group");
        };
        assert_eq!(*combinator, ConditionCombinator::All);
        assert_eq!(children.len(), 2);
        assert!(matches!(
            &children[0],
            ConditionNode::Atom(a) if a.lhs == "route.trust" && a.op == ConditionOp::Ge && a.rhs == "2"
        ));
        assert!(matches!(
            &children[1],
            ConditionNode::Atom(a) if !a.negated && a.lhs == "profile.read<Bool>(\"end_true\") ?: false" && a.op == ConditionOp::Truthy
        ));
        assert_eq!(
            serialize_condition_tree(&tree),
            "route.trust >= 2 && (profile.read<Bool>(\"end_true\") ?: false)"
        );

        let neg = parse_condition_tree("!(profile.read<Bool>(\"cleared\") ?: false)")
            .expect("parse negated elvis");
        assert!(matches!(
            &neg.root,
            ConditionNode::Atom(a) if a.negated && a.lhs == "profile.read<Bool>(\"cleared\") ?: false"
        ));
        assert_eq!(
            serialize_condition_tree(&neg),
            "!(profile.read<Bool>(\"cleared\") ?: false)"
        );
    }

    #[test]
    fn parenthesized_and_negated_conditions_preserve_closing_paren_and_never_degrade_to_raw() {
        use crate::model::{CommandFields, command_list::parse_command_list};

        let cases = [
            ("if !(a && b) {\n    \"ok\"\n}\n", "!(a && b)"),
            ("if !(flag == 1) {\n    \"ok\"\n}\n", "!(flag == 1)"),
            ("if !(true) {\n    \"ok\"\n}\n", "!true"),
            ("if (true) {\n    \"ok\"\n}\n", "true"),
            ("if a && (b || c) {\n    \"ok\"\n}\n", "a && (b || c)"),
            (
                "if !(profile.read<Bool>(\"cleared\") ?: false) {\n    \"ok\"\n}\n",
                "!(profile.read<Bool>(\"cleared\") ?: false)",
            ),
        ];

        for (src, expected_serialized) in cases {
            let (cmds, parse_err) = parse_command_list(src);
            assert!(parse_err.is_none(), "unexpected parse error for `{src}`: {parse_err:?}");
            let CommandFields::If { condition, .. } = &cmds[0].fields else {
                panic!("expected If command for {src}");
            };
            let tree = parse_condition_tree(condition)
                .unwrap_or_else(|| panic!("failed to parse extracted condition `{condition}` from `{src}`"));
            assert!(
                !matches!(tree.root, ConditionNode::Raw(_)),
                "condition `{condition}` degraded to Raw/fx!"
            );
            assert_eq!(serialize_condition_tree(&tree), expected_serialized);
        }

        // Removing down to 1 child in a negated group pushes negation cleanly onto the remaining child.
        let mut t = parse_condition_tree("!(a && b)").unwrap();
        assert!(t.remove_node(&[1]));
        assert_eq!(serialize_condition_tree(&t), "!a");
        assert!(matches!(
            &t.root,
            ConditionNode::Atom(a) if a.negated && a.lhs == "a"
        ));
    }

    #[test]
    fn empty_draft_groups_stay_alive_without_polluting_serialized_hks() {
        let mut tree = parse_condition_tree("a").unwrap();
        // Add an empty nested OR container directly under root.
        assert!(tree.add_child(
            &[],
            ConditionNode::Group {
                combinator: ConditionCombinator::Any,
                negated: false,
                children: Vec::new(),
            },
            ConditionCombinator::All,
        ));
        // Serialized `.hks` stays clean `"a"` — zero placeholder junk!
        assert_eq!(serialize_condition_tree(&tree), "a");
        assert!(matches!(
            tree.node(&[1]),
            Some(ConditionNode::Group {
                combinator: ConditionCombinator::Any,
                children,
                ..
            }) if children.is_empty()
        ));

        // Add first rule `b` inside the empty OR group -> still serializes cleanly without redundant parens.
        assert!(tree.add_child(
            &[1],
            ConditionNode::Atom(ConditionAtom {
                lhs: "b".into(),
                ..Default::default()
            }),
            ConditionCombinator::Any,
        ));
        assert_eq!(serialize_condition_tree(&tree), "a && b");

        // Add second rule `c` -> now serializes as a real parenthesized OR group!
        assert!(tree.add_child(
            &[1],
            ConditionNode::Atom(ConditionAtom {
                lhs: "c".into(),
                ..Default::default()
            }),
            ConditionCombinator::Any,
        ));
        assert_eq!(serialize_condition_tree(&tree), "a && (b || c)");

        // Dragging both rules out leaves the nested OR group intact as an empty drop zone,
        // while `.hks` stays clean `a && b && c`.
        assert!(tree.move_node(&[1, 0], &[], None));
        assert!(tree.move_node(&[1, 0], &[], None));
        assert!(matches!(
            tree.node(&[1]),
            Some(ConditionNode::Group { children, .. }) if children.is_empty()
        ));
        assert_eq!(serialize_condition_tree(&tree), "a && b && c");
    }

    #[test]
    fn screen_effects_and_storage_exists_helpers_roundtrip_cleanly() {
        for q in BUILTIN_CONDITION_QUERIES {
            let tree = parse_condition_tree(q.expr)
                .unwrap_or_else(|| panic!("query `{}` should parse", q.expr));
            assert!(
                !matches!(tree.root, ConditionNode::Raw(_)),
                "query `{}` should parse as structured atom, not Raw",
                q.expr
            );
            assert_eq!(serialize_condition_tree(&tree), q.expr);
        }

        let combined = ConditionTree {
            root: ConditionNode::Group {
                combinator: ConditionCombinator::All,
                negated: false,
                children: vec![
                    ConditionNode::Atom(ConditionAtom::screen_effects()),
                    ConditionNode::Atom(ConditionAtom::storage_exists("slot_1")),
                ],
            },
        };
        let serialized = serialize_condition_tree(&combined);
        assert_eq!(
            serialized,
            "display.screenEffects() && storage.exists(\"slot_1\")"
        );
        let reparsed = parse_condition_tree(&serialized).expect("reparse");
        assert_eq!(reparsed, combined);
    }
}
