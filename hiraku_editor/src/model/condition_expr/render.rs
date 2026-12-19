use super::command_list::semantic::{
    LiteralValue, ValueExpr,
    precedence::{AND, COMPARISON, EQUALITY, OR, UNARY, wrap_operand},
};
use super::parse::parse_condition_tree;
use super::tree::{
    ConditionAtom, ConditionCombinator, ConditionNode, ConditionOp, ConditionTree, DurationUnit,
    PointKind,
};

fn op_precedence(op: ConditionOp) -> u8 {
    match op {
        ConditionOp::Truthy => 0,
        ConditionOp::Eq | ConditionOp::Ne | ConditionOp::IsNull | ConditionOp::IsNotNull => {
            EQUALITY
        }
        ConditionOp::Gt | ConditionOp::Ge | ConditionOp::Lt | ConditionOp::Le => COMPARISON,
    }
}

fn serialize_atom(atom: &ConditionAtom, parent_min_prec: u8) -> String {
    if atom.is_untouched()
        && let Some(orig) = &atom.original
        && !orig.raw.is_empty()
    {
        return if parent_min_prec > 0 {
            wrap_operand(&orig.raw, parent_min_prec)
        } else {
            orig.raw.clone()
        };
    }

    let lhs_val = atom.lhs_value();
    match atom.op {
        ConditionOp::Truthy => {
            if atom.negated {
                format!("!{}", lhs_val.to_hks_min(UNARY))
            } else if parent_min_prec > 0 {
                lhs_val.to_hks_min(parent_min_prec)
            } else {
                lhs_val.to_hks()
            }
        }
        ConditionOp::IsNull | ConditionOp::IsNotNull => {
            let min = EQUALITY + 1;
            let lhs_fmt = lhs_val.to_hks_min(min);
            let core = format!("{lhs_fmt} {} null", atom.op.code());
            if atom.negated {
                format!("!({core})")
            } else if parent_min_prec > EQUALITY {
                format!("({core})")
            } else {
                core
            }
        }
        op => {
            let prec = op_precedence(op);
            let min = prec + 1;
            let lhs_fmt = lhs_val.to_hks_min(min);
            let rhs_val = atom
                .rhs_value()
                .unwrap_or_else(|| ValueExpr::Literal(LiteralValue::Int("0".into())));
            let rhs_fmt = rhs_val.to_hks_min(min);
            let core = format!("{lhs_fmt} {} {rhs_fmt}", op.code());
            if atom.negated {
                format!("!({core})")
            } else if parent_min_prec > prec {
                format!("({core})")
            } else {
                core
            }
        }
    }
}

fn combinator_precedence(combinator: ConditionCombinator) -> u8 {
    match combinator {
        ConditionCombinator::All => AND,
        ConditionCombinator::Any => OR,
    }
}

fn serialize_node_opt(node: &ConditionNode, parent_min_prec: u8) -> Option<String> {
    match node {
        ConditionNode::Atom(atom) => Some(serialize_atom(atom, parent_min_prec)),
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
                        flipped.original = None;
                        return Some(serialize_atom(&flipped, parent_min_prec));
                    }
                    let inner = serialize_node_opt(only, 0)?;
                    return Some(format!("!({inner})"));
                }
                return serialize_node_opt(only, parent_min_prec);
            }
            let own_prec = combinator_precedence(*combinator);
            let child_min = own_prec + 1;
            let joiner = format!(" {} ", combinator.op_str());
            let parts: Vec<String> = effective
                .into_iter()
                .filter_map(|c| serialize_node_opt(c, child_min))
                .collect();
            if parts.is_empty() {
                return None;
            }
            let is_multi = parts.len() > 1;
            let inner = parts.join(&joiner);
            if *negated {
                Some(format!("!({inner})"))
            } else if parent_min_prec > 0 && is_multi {
                Some(format!("({inner})"))
            } else {
                Some(inner)
            }
        }
        ConditionNode::Raw(raw) => {
            let r = raw.trim();
            if r.is_empty() {
                None
            } else if parent_min_prec > 0 {
                Some(wrap_operand(r, parent_min_prec))
            } else {
                Some(r.to_string())
            }
        }
    }
}

/// Serializes a visual [`ConditionTree`] back into clean `.hks` boolean syntax.
/// Empty temporary draft containers are automatically omitted so `.hks` output stays valid.
pub fn serialize_condition_tree(tree: &ConditionTree) -> String {
    serialize_node_opt(&tree.root, 0).unwrap_or_else(|| "true".to_string())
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
