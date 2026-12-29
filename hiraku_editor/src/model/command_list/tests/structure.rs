    use super::*;

    fn assert_deletion(source: &str, index: usize, expected: &str) {
        let (items, error) = parse_command_list(source);
        assert!(error.is_none(), "{source:?}: {error:?}");
        let result = delete_command(source, &items[index]).unwrap();
        assert_eq!(result, expected, "deleting item {index} from {source:?}");
        hiraku_script::parse_program(&result).expect("deleted script should still parse");
    }

    #[test]
    fn delete_inline_navigation_preserves_enclosing_if_and_next_statement() {
        assert_deletion(
            "if retry { story.goto(@z_intro) }\nstory.goto(@a_merge)",
            1,
            "if retry { }\nstory.goto(@a_merge)",
        );
    }

    #[test]
    fn delete_only_removes_one_separator_between_siblings() {
        let source = "a(); b(); c()";
        assert_deletion(source, 0, "b(); c()");
        assert_deletion(source, 1, "a(); c()");
        assert_deletion(source, 2, "a(); b()");
        assert_deletion("a(); b()", 1, "a()");
        assert_deletion("if ok { a(); b() }", 1, "if ok { b() }");
        assert_deletion("if ok { a(); b() }", 2, "if ok { a() }");
        assert_deletion("a() \t; b() // note", 1, "a() // note");
        assert_deletion("    a() ;\t// note", 0, "    // note");
    }

    #[test]
    fn delete_span_including_semicolon_keeps_other_separators() {
        let source = "a(); b(); c()";
        let mut middle = parse_command_list(source).0.remove(1);
        middle.span.end = source.rfind(';').unwrap() + 1;
        assert_eq!(delete_command(source, &middle).unwrap(), "a(); c()");

        let source = "a();; b()";
        let mut first = parse_command_list(source).0.remove(0);
        first.span.end = source.find(';').unwrap() + 1;
        assert_eq!(delete_command(source, &first).unwrap(), "; b()");
    }

    #[test]
    fn delete_preserves_comments_and_indentation() {
        assert_deletion(
            "    story.goto(@z_intro) // keep\nstory.goto(@a_merge)",
            0,
            "    // keep\nstory.goto(@a_merge)",
        );
        assert_deletion("/* lead */ story.goto(@z_intro)\n", 0, "/* lead */\n");
        assert_deletion("\ta() /* keep */\r\n", 0, "\t/* keep */\r\n");
        assert_deletion("if ok {\n    a()\n} // keep\nb()", 0, "// keep\nb()");
    }

    #[test]
    fn delete_own_line_includes_only_its_line_ending() {
        assert_deletion("a()\n    b()\nc()\n", 1, "a()\nc()\n");
        assert_deletion("a()\r\n\tb() ; \t\r\nc()", 1, "a()\r\nc()");
        assert_deletion("a()\n\tb()", 1, "a()\n");
    }

    #[test]
    fn delete_rejects_invalid_byte_ranges() {
        let source = "/* é */ a()";
        let mut item = parse_command_list(source).0.remove(0);
        let inside = source.find('é').unwrap() + 1;
        for span in [
            inside..source.len(),
            0..inside,
            0..source.len() + 1,
            inside..0,
        ] {
            item.span = span;
            assert_eq!(delete_command(source, &item), None);
        }
    }

    #[test]
    fn parses_dialogue_choice_and_navigation_with_indentation() {
        let src = r#"// Intro comment
"Hero": "Hello world!"
choice {
    option("Go A") {
        story.goto(@route_a.day1)
    }
    option("Go B") {
        delay().time(500ms).await()
    }
}
"#;
        let (items, err) = parse_command_list(src);
        assert!(err.is_none(), "unexpected parse error: {err:?}");
        assert_eq!(items[0].kind, CommandKind::Comment);
        assert_eq!(items[1].kind, CommandKind::Dialogue);
        assert_eq!(items[2].kind, CommandKind::Choice);
        assert_eq!(items[3].kind, CommandKind::ChoiceOption);
        assert_eq!(items[3].indent, 1);
        assert_eq!(items[4].kind, CommandKind::Navigate);
        assert_eq!(items[4].indent, 2);
        assert_eq!(items[5].kind, CommandKind::ChoiceOption);
        assert_eq!(items[6].kind, CommandKind::Wait);
        assert_eq!(items[6].indent, 2);
    }

    #[test]
    fn lossless_dialogue_edit_updates_exact_span() {
        let src = "\"Hero\": \"Old line\"\ndelay().time(500ms).await()\n";
        let (items, _) = parse_command_list(src);
        let updated = apply_command_edit(
            src,
            &items[0],
            &CommandFields::Dialogue {
                mode: DialogueMode::Speak,
                speaker: "Guide".into(),
                speaker_is_ident: false,
                text: "New line".into(),
                reading: String::new(),
                language: String::new(),
                reading_summary: String::new(),
            },
        )
        .unwrap();
        assert_eq!(
            updated,
            "\"Guide\": \"New line\"\ndelay().time(500ms).await()\n"
        );
    }

    #[test]
    fn choice_and_chained_option_roundtrip_and_insert_option() {
        let src = r#"choice {
    prompt("Pick a door")
    option("Secret Door").enable(g_clearedA && g_clearedB) {
        story.call(@secret_route)
    }
}
"#;
        let (items, err) = parse_command_list(src);
        assert!(err.is_none(), "unexpected parse error: {err:?}");
        assert_eq!(items[0].kind, CommandKind::Choice);
        assert!(matches!(
            &items[0].fields,
            CommandFields::Choice {
                prompt,
                prompt_is_expr: false,
                prompt_span: Some(_),
                has_dynamic_prompt_branch: false,
            } if prompt == "Pick a door"
        ));
        assert_eq!(items[1].kind, CommandKind::ChoiceOption);
        assert_eq!(
            items[1].fields,
            CommandFields::ChoiceOption {
                label: "Secret Door".into(),
                enable: "g_clearedA && g_clearedB".into(),
                params: String::new(),
            }
        );
        assert_eq!(items[2].kind, CommandKind::Navigate);
        assert_eq!(items[2].indent, 2);

        // Editing Choice prompt updates the in-body `prompt(...)` statement (NEVER legacy `choice("...")`).
        let mut next_choice_fields = items[0].fields.clone();
        if let CommandFields::Choice { prompt, .. } = &mut next_choice_fields {
            *prompt = "Choose wisely".into();
        }
        let edited_choice = apply_command_edit(src, &items[0], &next_choice_fields).unwrap();
        assert!(
            edited_choice.contains("choice {\n    prompt(\"Choose wisely\")\n"),
            "must edit in-body prompt statement: {edited_choice}"
        );
        assert!(
            !edited_choice.contains("choice(\"Choose wisely\")"),
            "must never emit removed 2-arg choice overload: {edited_choice}"
        );

        let edited = apply_command_edit(
            src,
            &items[1],
            &CommandFields::ChoiceOption {
                label: "True Door".into(),
                enable: "g_unlocked".into(),
                params: ".{ slot: 1 }".into(),
            },
        )
        .unwrap();
        assert!(
            edited.contains("option(\"True Door\").enable(g_unlocked).params(.{ slot: 1 }) {"),
            "unexpected edited source: {edited}"
        );
        assert!(edited.contains("story.call(@secret_route)"));

        let added = insert_option_into_choice(&edited, &parse_command_list(&edited).0, 0).unwrap();
        let (items_after, err_after) = parse_command_list(&added);
        assert!(err_after.is_none(), "inserted option should parse cleanly: {err_after:?}");
        let option_count = items_after
            .iter()
            .filter(|i| i.kind == CommandKind::ChoiceOption)
            .count();
        assert_eq!(option_count, 2);
    }

    #[test]
    fn p1_11_choice_prompt_add_clear_expr_and_conditional_preserve_0_5_syntax() {
        // 1. Adding a prompt to a promptless choice inserts `prompt("...")` inside the block.
        let no_prompt = "choice {\n    option(\"A\") {\n        \"N\": \"ok\"\n    }\n}\n";
        let (items0, err0) = parse_command_list(no_prompt);
        assert!(err0.is_none());
        assert_eq!(items0[0].summary, "choice (1 options)");
        let mut f0 = items0[0].fields.clone();
        if let CommandFields::Choice { prompt, .. } = &mut f0 {
            *prompt = "Pick one".into();
        }
        let with_prompt = apply_command_edit(no_prompt, &items0[0], &f0).unwrap();
        assert!(
            with_prompt.contains("choice {\n    prompt(\"Pick one\")\n    option(\"A\")"),
            "unexpected inserted prompt:\n{with_prompt}"
        );
        let diags = hiraku_engine::authoring::check_story_sources(vec![
            hiraku_script::ScriptSource {
                path: "test_choice.hks".into(),
                namespace: None,
                source: with_prompt.clone(),
            },
        ]);
        assert!(diags.is_empty(), "generated choice must compile cleanly: {diags:?}\n{with_prompt}");

        // 2. Clearing a prompt removes the `prompt(...)` statement cleanly.
        let (items1, _) = parse_command_list(&with_prompt);
        let mut f1 = items1[0].fields.clone();
        if let CommandFields::Choice { prompt, .. } = &mut f1 {
            prompt.clear();
        }
        let cleared = apply_command_edit(&with_prompt, &items1[0], &f1).unwrap();
        assert!(!cleared.contains("prompt("), "prompt line should be removed:\n{cleared}");
        assert!(cleared.contains("option(\"A\")"), "{cleared}");

        // 3. Dynamic expression `prompt(titleVar)` preserves expression mode!
        let expr_src = "let titleVar = \"Hi\"\nchoice {\n    prompt(titleVar)\n    option(\"A\") {}\n}\n";
        let (items2, _) = parse_command_list(expr_src);
        let choice_item = items2.iter().find(|i| i.kind == CommandKind::Choice).unwrap();
        assert!(matches!(
            &choice_item.fields,
            CommandFields::Choice {
                prompt,
                prompt_is_expr: true,
                prompt_span: Some(_),
                ..
            } if prompt == "titleVar"
        ));
        let mut f2 = choice_item.fields.clone();
        if let CommandFields::Choice { prompt, .. } = &mut f2 {
            *prompt = "titleVar + \"!\"".into();
        }
        let edited_expr = apply_command_edit(expr_src, choice_item, &f2).unwrap();
        assert!(edited_expr.contains("prompt(titleVar + \"!\")"), "{edited_expr}");

        // 4. Conditional branch prompt sets `has_dynamic_prompt_branch = true` and preserves branches!
        let cond_src = "let urgent = true\nchoice {\n    if urgent {\n        prompt(\"Now!\")\n    } else {\n        prompt(\"Later\")\n    }\n    option(\"Go\") {}\n}\n";
        let (items3, _) = parse_command_list(cond_src);
        let cond_choice = items3.iter().find(|i| i.kind == CommandKind::Choice).unwrap();
        assert!(matches!(
            &cond_choice.fields,
            CommandFields::Choice {
                prompt,
                prompt_span: None,
                has_dynamic_prompt_branch: true,
                ..
            } if prompt.is_empty()
        ));

        // 5. R2-P1-5: `prompt(...)` inside `when` arm or nested expression sets
        //    `has_dynamic_prompt_branch = true` AND renderer NEVER inserts a duplicate prompt!
        let when_src = "choice {\n    when mood {\n        .happy -> { prompt(\"Smile?\") }\n        .sad -> { prompt(\"Comfort?\") }\n    }\n    option(\"Yes\") {}\n}\n";
        let (items4, _) = parse_command_list(when_src);
        let when_choice = items4.iter().find(|i| i.kind == CommandKind::Choice).unwrap();
        assert!(matches!(
            &when_choice.fields,
            CommandFields::Choice {
                prompt_span: None,
                has_dynamic_prompt_branch: true,
                ..
            }
        ));
        let mut forced_prompt = when_choice.fields.clone();
        if let CommandFields::Choice { prompt, .. } = &mut forced_prompt {
            *prompt = "Duplicate?".into();
        }
        let rendered_when = apply_command_edit(when_src, when_choice, &forced_prompt).unwrap();
        assert!(
            !rendered_when.contains("prompt(\"Duplicate?\")"),
            "must NEVER insert duplicate unconditional prompt when `when` arm calls prompt:\n{rendered_when}"
        );

        // Nested `let` / expression `prompt(...)` is also detected.
        let nested_src = "choice {\n    let _ = if flag { prompt(\"A\") } else { () }\n    option(\"Go\") {}\n}\n";
        let (items5, _) = parse_command_list(nested_src);
        let nested_choice = items5.iter().find(|i| i.kind == CommandKind::Choice).unwrap();
        assert!(matches!(
            &nested_choice.fields,
            CommandFields::Choice {
                prompt_span: None,
                has_dynamic_prompt_branch: true,
                ..
            }
        ));

        // Builder-scope awareness: a `prompt(...)` inside an `option(...) { choice { prompt(...) } }`
        // belongs to the inner choice, NOT the outer choice!
        let inner_choice_src = "choice {\n    option(\"Nested\") {\n        choice {\n            prompt(\"Inner\")\n            option(\"Sub\") {}\n        }\n    }\n}\n";
        let (items6, _) = parse_command_list(inner_choice_src);
        let outer_choice = items6.iter().find(|i| i.kind == CommandKind::Choice).unwrap();
        assert!(matches!(
            &outer_choice.fields,
            CommandFields::Choice {
                prompt_span: None,
                has_dynamic_prompt_branch: false,
                ..
            }
        ));
    }

    #[test]
    fn a_conditional_initializer_edits_as_one_binding_next_to_a_standalone_branch() {
        let src = r#"let x = if ready() { "one" }
else if other { "two" } else { "three" }
if flag { log(x) }
"#;
        let (items, error) = parse_command_list(src);
        assert!(error.is_none(), "{error:?}");
        assert_eq!(items.len(), 3);
        let mut fields = items[0].fields.clone();
        let CommandFields::Variable { expr, .. } = &mut fields else {
            panic!("conditional initializer must stay part of the binding")
        };
        assert_eq!(expr, &src["let x = ".len()..src.find("\nif flag").unwrap()]);
        *expr = expr.replace("ready()", "enabled");
        let edited = apply_command_edit(src, &items[0], &fields).unwrap();
        assert_eq!(edited, src.replace("ready()", "enabled"));
        assert!(matches!(items[1].fields, CommandFields::If { has_else: false, .. }));
    }

    #[test]
    fn parses_structured_if_else_if_else_and_edits_losslessly() {
        let src = r#"if a > 1 {
    "A": "Branch 1"
} else {
    if b == 2 {
        "B": "Branch 2"
    } else {
        "C": "Fallback"
    }
}
"#;
        let (items, err) = parse_command_list(src);
        assert!(err.is_none(), "unexpected parse error: {err:?}");
        assert_eq!(items.len(), 6);
        assert_eq!(items[0].summary, "When a > 1");
        assert_eq!(items[0].indent, 0);
        assert_eq!(
            items[0].fields,
            CommandFields::If {
                condition: "a > 1".into(),
                is_else_if: false,
                has_else: true,
            }
        );
        assert_eq!(items[1].indent, 1);
        assert_eq!(items[2].summary, "Else when b == 2");
        assert_eq!(items[2].indent, 0);
        assert_eq!(
            items[2].fields,
            CommandFields::If {
                condition: "b == 2".into(),
                is_else_if: true,
                has_else: true,
            }
        );
        assert_eq!(items[3].indent, 1);
        assert_eq!(items[4].summary, "Otherwise");
        assert_eq!(items[4].indent, 0);
        assert_eq!(items[4].fields, CommandFields::Else);
        assert_eq!(items[5].indent, 1);

        // Lossless condition edit preserves `then` and `else { if ... }` bodies.
        let edited = apply_command_edit(
            src,
            &items[0],
            &CommandFields::If {
                condition: "score >= 10".into(),
                is_else_if: false,
                has_else: true,
            },
        )
        .unwrap();
        assert!(edited.starts_with("if score >= 10 {"));
        assert!(edited.contains("if b == 2"));
        assert!(edited.contains("\"C\": \"Fallback\""));

        // `insert_else_into_if` appends an else block when absent.
        let simple = "if flag {\n    \"A\": \"Hi\"\n}\n";
        let (s_items, s_err) = parse_command_list(simple);
        assert!(s_err.is_none());
        let with_else = insert_else_into_if(simple, &s_items[0]).unwrap();
        let (w_items, w_err) = parse_command_list(&with_else);
        assert!(w_err.is_none(), "with_else error: {w_err:?}");
        assert!(w_items.iter().any(|i| i.fields == CommandFields::Else));
    }

    #[test]
    fn choice_and_if_with_braces_in_header_preserve_body() {
        let src = "choice {\n    prompt(\"Pick {A}\")\n    option(\"A\") {\n        \"N\": \"ok\"\n    }\n}\n";
        let (items, err) = parse_command_list(src);
        assert!(err.is_none());
        let mut next_fields = items[0].fields.clone();
        if let CommandFields::Choice { prompt, .. } = &mut next_fields {
            *prompt = "Pick {B}".into();
        }
        let edited = apply_command_edit(src, &items[0], &next_fields).unwrap();
        assert!(edited.starts_with("choice {\n    prompt(\"Pick {B}\")\n"));
        assert!(edited.contains("option(\"A\")"));
    }

    #[test]
    fn drag_reorder_moves_top_level_and_nested_block_siblings_cleanly() {
        let src = "\"A\": \"one\"\nif flag {\n    \"B\": \"in_if_1\"\n    \"C\": \"in_if_2\"\n} else {\n    \"D\": \"in_else\"\n}\n\"E\": \"last\"";
        let (items, err) = parse_command_list(src);
        assert!(err.is_none());

        // Move last top-level command ("E") before first ("A") — handles EOF without trailing newline.
        let e_idx = items.iter().position(|c| c.summary.contains("last")).unwrap();
        let (moved_up, new_idx) = reorder_command_in_siblings(src, &items, e_idx, 0).unwrap();
        assert!(moved_up.starts_with("\"E\": \"last\"\n\"A\": \"one\"\n"));
        assert_eq!(new_idx, 0);

        // Move whole `if/else` block down past "E" (preserving nested body intact).
        let if_idx = items
            .iter()
            .position(|c| matches!(&c.fields, CommandFields::If { condition, .. } if condition == "flag"))
            .unwrap();
        let (siblings, _) = movable_sibling_indices(src, &items, if_idx).unwrap();
        assert_eq!(siblings.len(), 3, "top-level siblings: A, if/else, E");
        let (moved_down, new_if_idx) =
            reorder_command_in_siblings(src, &items, if_idx, 3).unwrap();
        assert!(moved_down.starts_with("\"A\": \"one\"\n\"E\": \"last\"\nif flag {"));
        let (reparsed, err2) = parse_command_list(&moved_down);
        assert!(err2.is_none());
        assert!(matches!(
            &reparsed[new_if_idx].fields,
            CommandFields::If { condition, .. } if condition == "flag"
        ));

        // Reorder nested siblings inside `if` without crossing into `else`.
        let b_idx = items.iter().position(|c| c.summary.contains("in_if_1")).unwrap();
        let (if_siblings, from_pos) = movable_sibling_indices(src, &items, b_idx).unwrap();
        assert_eq!(if_siblings.len(), 2);
        assert_eq!(from_pos, 0);
        let (nested_moved, new_b_idx) =
            reorder_command_in_siblings(src, &items, b_idx, 2).unwrap();
        assert!(nested_moved.contains("    \"C\": \"in_if_2\"\n    \"B\": \"in_if_1\"\n} else {"));
        let (reparsed2, err3) = parse_command_list(&nested_moved);
        assert!(err3.is_none());
        assert!(reparsed2[new_b_idx].summary.contains("in_if_1"));

        // `else` clause itself cannot be independently dragged away from its `if`.
        let else_idx = items
            .iter()
            .position(|c| matches!(c.fields, CommandFields::Else))
            .unwrap();
        assert!(movable_sibling_indices(src, &items, else_idx).is_none());
    }

    #[test]
    fn parses_and_losslessly_edits_while_condition() {
        let src = "var solved = false\nwhile !solved {\n    \"Alice\": \"Try again.\"\n}\n";
        let (items, err) = parse_command_list(src);
        assert!(err.is_none());
        let while_item = items
            .iter()
            .find(|c| matches!(&c.fields, CommandFields::While { .. }))
            .expect("should parse while statement as CommandFields::While");
        assert_eq!(
            while_item.fields,
            CommandFields::While {
                condition: "!solved".to_string()
            }
        );
        let edited = apply_command_edit(
            src,
            while_item,
            &CommandFields::While {
                condition: "true".to_string(),
            },
        )
        .expect("should apply while edit");
        assert!(edited.contains("while true {\n    \"Alice\": \"Try again.\"\n}"));
    }

    #[test]
    fn parses_click_skip_container_block_and_inserts_inside() {
        let src = "story.withClickSkip() {\n    delay().time(1s).await()\n}\n";
        let (items, err) = parse_command_list(src);
        assert!(err.is_none(), "unexpected parse error: {err:?}");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].kind, CommandKind::ControlFlow);
        assert_eq!(
            items[0].fields,
            CommandFields::ScopedBlock(ScopedCommand::ClickSkip)
        );
        assert_eq!(items[1].indent, 1);
        assert_eq!(items[1].kind, CommandKind::Wait);

        let inserted = insert_command_into_block(src, &items[0], NewCommandPreset::Curtain)
            .expect("should insert inside click-skip block");
        let (after, err2) = parse_command_list(&inserted);
        assert!(err2.is_none(), "inserted click-skip should parse: {err2:?}");
        assert_eq!(after.len(), 3);
        assert_eq!(after[2].indent, 1);
    }

    #[test]
    fn assign_preset_and_if_else_branch_roundtrip() {
        let src = "var flag = false\nchoice {\n    option(\"Pick\") {\n        \"Narrator\": \"Picked.\"\n    }\n}\nif flag {\n    \"Narrator\": \"True.\"\n}\n";
        let (items, err) = parse_command_list(src);
        assert!(err.is_none());

        // Insert `Set Variable` inside the choice option block.
        let opt_item = items
            .iter()
            .find(|c| matches!(c.fields, CommandFields::ChoiceOption { .. }))
            .expect("choice option");
        let with_assign =
            insert_command_into_block(src, opt_item, NewCommandPreset::Assign).expect("insert assign");
        let (items2, err2) = parse_command_list(&with_assign);
        assert!(err2.is_none());
        let assign_item = items2
            .iter()
            .find(|c| matches!(c.fields, CommandFields::Assign { .. }))
            .expect("assign command");
        let edited = apply_command_edit(
            &with_assign,
            assign_item,
            &CommandFields::Assign {
                target: "flag".into(),
                expr: "true".into(),
            },
        )
        .expect("edit assign");
        assert!(edited.contains("flag = true"));

        // Add `else` branch to `if flag { ... }` and insert a command inside `else`.
        let (items3, err3) = parse_command_list(&edited);
        assert!(err3.is_none());
        let if_item = items3
            .iter()
            .find(|c| matches!(c.fields, CommandFields::If { has_else: false, .. }))
            .expect("if item without else");
        let with_else = insert_else_into_if(&edited, if_item).expect("insert else");
        let (items4, err4) = parse_command_list(&with_else);
        assert!(err4.is_none());
        assert!(items4.iter().any(|c| matches!(c.fields, CommandFields::Else)));
        assert!(
            items4
                .iter()
                .any(|c| matches!(c.fields, CommandFields::If { has_else: true, .. }))
        );
    }
