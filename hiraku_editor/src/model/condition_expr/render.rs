use super::parse::{parse_condition_tree, strip_outer_parens};
use super::tree::{
    ConditionAtom, ConditionCombinator, ConditionNode, ConditionOp, ConditionTree, DurationUnit,
    PointKind,
};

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

pub fn format_point_expr(kind: PointKind, x: &str, y: &str) -> String {
    let xs = if x.trim().is_empty() { "0" } else { x.trim() };
    let ys = if y.trim().is_empty() { "0" } else { y.trim() };
    format!("{}({xs}, {ys})", kind.prefix())
}

pub fn format_duration_expr(num: &str, unit: DurationUnit) -> String {
    let n = if num.trim().is_empty() { "0" } else { num.trim() };
    format!("{n}{}", unit.suffix())
}
