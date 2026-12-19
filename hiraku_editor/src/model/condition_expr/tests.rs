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
fn preserves_untouched_bool_equality_and_classifies_value_sources() {
    // Untouched `flag == false` must NOT be silently rewritten into `!flag` when a sibling atom changes!
    let mut tree = parse_condition_tree("flag == false && hasKey(\"a\")").expect("parse");
    assert_eq!(serialize_condition_tree(&tree), "flag == false && hasKey(\"a\")");
    if let Some(ConditionNode::Atom(second)) = tree.node_mut(&[1]) {
        second.lhs = "hasKey(\"b\")".into();
        second.original = None;
    }
    assert_eq!(
        serialize_condition_tree(&tree),
        "flag == false && hasKey(\"b\")"
    );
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

#[test]
fn precedence_exact_elvis_on_lhs_rhs_and_negation_roundtrips_valid_hks() {
    use crate::model::authoring::ProfileValueKind;
    use crate::model::command_list::semantic::{
        LiteralValue, ProfileFallback, ProfileRead, TypeSelection, ValueExpr,
    };

    // Mandatory Wave 3A test 5:
    // (a) `(profile.read<Int>("score") ?: 0) >= 10`
    // (b) `score > (profile.read<Int>("min") ?: 0)` (RHS Elvis!)
    // (c) `!(profile.read<Bool>("cleared") ?: false)`
    for expr in [
        r#"(profile.read<Int>("score") ?: 0) >= 10"#,
        r#"score > (profile.read<Int>("min") ?: 0)"#,
        r#"!(profile.read<Bool>("cleared") ?: false)"#,
    ] {
        let tree = parse_condition_tree(expr).unwrap_or_else(|| panic!("parse `{expr}`"));
        assert_eq!(serialize_condition_tree(&tree), expr);
    }

    // Editing the RHS Elvis key programmatically MUST preserve valid `( ... )` around RHS Elvis!
    let mut rhs_tree =
        parse_condition_tree(r#"score > (profile.read<Int>("min") ?: 0)"#).expect("parse rhs elvis");
    let ConditionNode::Atom(atom) = &mut rhs_tree.root else {
        panic!("expected single atom");
    };
    assert_eq!(atom.operand_kind(), ConditionOperandKind::StoryVariable);
    atom.set_rhs_value(Some(ValueExpr::ProfileRead(ProfileRead::new(
        "threshold",
        TypeSelection::Explicit(ProfileValueKind::Int),
        ProfileFallback::Literal(LiteralValue::Int("5".into())),
    ))));
    let updated = serialize_condition_tree(&rhs_tree);
    assert_eq!(updated, r#"score > (profile.read<Int>("threshold") ?: 5)"#);
    assert!(
        hiraku_script::parse_program(&format!("if {updated} {{}}\n")).is_ok(),
        "serialized RHS Elvis condition must parse as valid HKS: {updated}"
    );
}
