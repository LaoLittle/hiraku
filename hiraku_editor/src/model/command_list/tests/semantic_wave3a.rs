use super::*;
use crate::model::async_tasks::{
    can_await_command, can_split_deferred, split_command_to_deferred_await,
};
use crate::model::authoring::{
    AuthoringIndex, ProfileValueKind, validate_profile_key, validate_save_slot_key,
};

#[test]
fn annotated_generic_profile_read_edit_preserves_type_annotation_and_generic_arg() {
    // Mandatory Wave 3A Test 1:
    // `let cleared: Bool? = profile.read<Bool>("cleared")` -> editing key to `"route_a"`
    // produces `let cleared: Bool? = profile.read<Bool>("route_a")`.
    let src = "let cleared: Bool? = profile.read<Bool>(\"cleared\")\n";
    let ctx = SemanticContext::story("scripts/entry.hks", None);
    let stmts = analyze_source(&ctx, src);
    assert_eq!(stmts.len(), 1);
    let SemanticStatement::Variable(orig) = &stmts[0] else {
        panic!("expected VariableCommand, got {:?}", stmts[0]);
    };
    assert_eq!(orig.binding.annotation.as_deref(), Some("Bool?"));

    let mut edited = orig.clone();
    let Some(ValueExpr::ProfileRead(ref mut read)) = edited.value else {
        panic!("expected ProfileRead value");
    };
    assert_eq!(read.ty, TypeSelection::Explicit(ProfileValueKind::Bool));
    read.key = Box::new(ValueExpr::string("route_a"));

    let outcome = plan_variable_edit(src, orig, &edited);
    let EditOutcome::ValueChanged(plan) = outcome else {
        panic!("expected ValueChanged, got {outcome:?}");
    };
    let next = plan.apply_validated(src).expect("valid HKS patch");
    assert_eq!(next, "let cleared: Bool? = profile.read<Bool>(\"route_a\")\n");

    // Also verify bridge `parse_command_list` keeps `: Bool?` and `<Bool>` intact!
    let (cmds, err) = parse_command_list(src);
    assert!(err.is_none());
    assert!(matches!(
        &cmds[0].fields,
        CommandFields::Variable {
            type_annotation,
            expr,
            ..
        } if type_annotation == "Bool?" && expr == "profile.read<Bool>(\"cleared\")"
    ));
}

#[test]
fn inferred_profile_read_with_elvis_fallback_preserves_inferred_form_and_edits_losslessly() {
    // Mandatory Wave 3A Test 2:
    // `let lang = profile.read("locale") ?: "ja"` -> inferred read preserves absence of `<String>`
    // unless type selector changes; fallback `"ja"` edits losslessly.
    let src = "let lang = profile.read(\"locale\") ?: \"ja\"\n";
    let ctx = SemanticContext::story("scripts/entry.hks", None);
    let stmts = analyze_source(&ctx, src);
    let SemanticStatement::Variable(orig) = &stmts[0] else {
        panic!("expected VariableCommand");
    };
    let Some(ValueExpr::ProfileRead(read)) = &orig.value else {
        panic!("expected ProfileRead");
    };
    assert_eq!(read.ty, TypeSelection::Inferred);
    assert_eq!(
        read.fallback,
        ProfileFallback::Literal(LiteralValue::String("ja".into()))
    );

    // 1. Edit fallback `"ja"` -> `"en"` without touching `ty`: `<String>` stays omitted!
    let mut edit_fb = orig.clone();
    if let Some(ValueExpr::ProfileRead(ref mut r)) = edit_fb.value {
        r.fallback = ProfileFallback::Literal(LiteralValue::String("en".into()));
    }
    let next_fb = plan_variable_edit(src, orig, &edit_fb)
        .plan()
        .unwrap()
        .apply_validated(src)
        .unwrap();
    assert_eq!(next_fb, "let lang = profile.read(\"locale\") ?: \"en\"\n");

    // 2. Explicitly switch type selector to `Explicit(String)` -> inserts `<String>` cleanly!
    let mut edit_ty = orig.clone();
    if let Some(ValueExpr::ProfileRead(ref mut r)) = edit_ty.value {
        r.ty = TypeSelection::Explicit(ProfileValueKind::String);
    }
    let next_ty = plan_variable_edit(src, orig, &edit_ty)
        .plan()
        .unwrap()
        .apply_validated(src)
        .unwrap();
    assert_eq!(next_ty, "let lang = profile.read<String>(\"locale\") ?: \"ja\"\n");
}

#[test]
fn suspend_slot_optional_and_nullable_policy_toggles_cleanly_and_preserves_bare_call() {
    // Mandatory Wave 3A Test 3:
    // `storage.setSuspendSlot("continue")` <-> `SuspendPolicy::Disabled` emits
    // `storage.setSuspendSlot(null)`; untouched `storage.setSuspendSlot()` stays byte-identical.
    let ctx = SemanticContext::story("startup.hks", None);

    let src_slot = "storage.setSuspendSlot(\"continue\")\n";
    let stmts = analyze_source(&ctx, src_slot);
    let SemanticStatement::Invoke(orig) = &stmts[0] else {
        panic!("expected Invoke");
    };
    assert_eq!(
        orig.operation,
        Operation::SaveSlot(SaveSlotCommand::Suspend(SuspendPolicy::Slot(
            ValueExpr::string("continue")
        )))
    );

    // Toggle to `Disabled` -> emits `storage.setSuspendSlot(null)`
    let mut disabled = orig.clone();
    disabled.operation = Operation::SaveSlot(SaveSlotCommand::Suspend(SuspendPolicy::Disabled));
    let next_null = plan_invocation_edit(src_slot, orig, &disabled)
        .plan()
        .unwrap()
        .apply_validated(src_slot)
        .unwrap();
    assert_eq!(next_null, "storage.setSuspendSlot(null)\n");

    // Toggle back from `null` to `"quick_1"` -> emits `storage.setSuspendSlot("quick_1")`
    let stmts_null = analyze_source(&ctx, &next_null);
    let SemanticStatement::Invoke(parsed_null) = &stmts_null[0] else {
        panic!("expected Invoke");
    };
    assert_eq!(
        parsed_null.operation,
        Operation::SaveSlot(SaveSlotCommand::Suspend(SuspendPolicy::Disabled))
    );
    let mut reenabled = parsed_null.clone();
    reenabled.operation = Operation::SaveSlot(SaveSlotCommand::Suspend(SuspendPolicy::Slot(
        ValueExpr::string("quick_1"),
    )));
    let next_slot = plan_invocation_edit(&next_null, parsed_null, &reenabled)
        .plan()
        .unwrap()
        .apply_validated(&next_null)
        .unwrap();
    assert_eq!(next_slot, "storage.setSuspendSlot(\"quick_1\")\n");

    // Bare `storage.setSuspendSlot()` parses as `SuspendPolicy::Omitted` and stays byte-identical when unedited.
    let src_bare = "storage.setSuspendSlot()\n";
    let stmts_bare = analyze_source(&ctx, src_bare);
    let SemanticStatement::Invoke(bare) = &stmts_bare[0] else {
        panic!("expected Invoke");
    };
    assert_eq!(
        bare.operation,
        Operation::SaveSlot(SaveSlotCommand::Suspend(SuspendPolicy::Omitted))
    );
    assert_eq!(bare.to_hks(), "storage.setSuspendSlot()");
    assert_eq!(
        plan_invocation_edit(src_bare, bare, bare),
        EditOutcome::Unchanged
    );
}

#[test]
fn profile_keys_allow_slashes_while_save_slots_enforce_ascii_storage_keys() {
    // Mandatory Wave 3A Test 4
    assert!(validate_profile_key("gallery/source/cg_01").is_ok());
    assert!(validate_profile_key("hiraku/read/story/0").is_ok());
    assert!(validate_profile_key("   ").is_err());

    assert!(validate_save_slot_key("continue").is_ok());
    assert!(validate_save_slot_key("quick-save_1").is_ok());
    assert!(validate_save_slot_key("bad/slot").is_err());
    assert!(validate_save_slot_key("../escape").is_err());
}

#[test]
fn project_functions_resolve_as_typed_project_fn_operations_and_never_rewrite_to_profile_write() {
    // Mandatory Wave 3A Test 6:
    // User-defined `global fn setClearBool(key: String, value: Bool)` resolves via `AuthoringIndex`
    // as `Operation::ProjectFn` with typed parameter descriptors (`key: String`, `value: Bool`)
    // and is never rewritten into `profile.write(...)`.
    let mut index = AuthoringIndex::default();
    index.upsert_document(
        "scripts/common.hks",
        "global fn setClearBool(key: String, value: Bool) {\n    profile.write<Bool>(key, value)\n}\n",
        1,
    );
    let story_src = concat!(
        "let .{ setClearBool } = @common\n",
        "setClearBool(\"ending/true_clear\", true)\n",
    );
    index.upsert_document("scripts/ending.hks", story_src, 1);

    let ctx = SemanticContext::story("scripts/ending.hks", Some(&index));
    let stmts = analyze_source(&ctx, story_src);
    let SemanticStatement::Invoke(inv) = &stmts[0] else {
        panic!("expected Invoke for setClearBool, got {:?}", stmts);
    };
    let Operation::ProjectFn(ref call) = inv.operation else {
        panic!("expected Operation::ProjectFn, got {:?}", inv.operation);
    };
    assert_eq!(call.callee, "setClearBool");
    assert_eq!(call.definition_path, "scripts/common.hks");
    assert_eq!(call.definition_line, 1);
    assert_eq!(call.params.len(), 2);
    assert_eq!(call.params[0].name, "key");
    assert_eq!(call.params[0].ty.as_str(), "String");
    assert_eq!(call.params[1].name, "value");
    assert_eq!(call.params[1].ty.as_str(), "Bool");
    assert!(!inv.can_await());
    assert!(!inv.can_split_deferred());

    // Editing arg 0 patches only the argument and preserves `setClearBool(...)` (never `profile.write`).
    let mut updated = inv.clone();
    if let Operation::ProjectFn(ref mut c) = updated.operation {
        c.args[0].value = ValueExpr::string("ending/good_clear");
    }
    let edited = plan_invocation_edit(story_src, inv, &updated)
        .plan()
        .unwrap()
        .apply_validated(story_src)
        .unwrap();
    assert!(edited.contains("setClearBool(\"ending/good_clear\", true)"));
    assert!(!edited.contains("profile.write"));
}

#[test]
fn synchronous_unit_operations_forbid_await_and_split_deferred_in_both_semantic_and_command_list() {
    // Mandatory Wave 3A Test 7:
    // Synchronous `Unit` operations (`profile.write`, Story `storage.save`, `ui.set`,
    // `printer.clear`, `story.markScene`) return `can_await == false` and `can_split_deferred == false`.
    let src = concat!(
        "profile.write(\"flag\", true)\n",
        "storage.save(\"continue\")\n",
        "ui.set(.dialogue, @ui.dialogue.view)\n",
        "printer.clear()\n",
        "story.markScene()\n",
        "bg(\"courtyard\").time(600ms).await()\n",
    );
    let ctx = SemanticContext::story("startup.hks", None);
    let stmts = analyze_source(&ctx, src);
    assert_eq!(stmts.len(), 6);
    for sync_stmt in &stmts[..5] {
        let SemanticStatement::Invoke(inv) = sync_stmt else {
            panic!("expected Invoke, got {sync_stmt:?}");
        };
        assert!(!inv.can_await(), "{} must not allow await", inv.to_hks());
        assert!(
            !inv.can_split_deferred(),
            "{} must not allow split deferred",
            inv.to_hks()
        );
    }
    let SemanticStatement::Invoke(bg_inv) = &stmts[5] else {
        panic!("expected Invoke for bg");
    };
    assert!(bg_inv.can_await());
    assert!(bg_inv.can_split_deferred());

    // Also verify `CommandItem`-level `can_await_command` / `can_split_deferred` / `split_command_to_deferred_await`!
    let (cmds, err) = parse_command_list(src);
    assert!(err.is_none());
    assert_eq!(cmds.len(), 6);
    for item in &cmds[..5] {
        assert!(!can_await_command(item), "row `{}` cannot await", item.summary);
        assert!(!can_split_deferred(item), "row `{}` cannot split", item.summary);
        assert_eq!(
            split_command_to_deferred_await(src, item, "task_1"),
            None,
            "splitting synchronous `{}` must be refused",
            item.raw_source
        );
    }
    assert!(can_await_command(&cmds[5]));
    assert!(can_split_deferred(&cmds[5]));
    let split_bg = split_command_to_deferred_await(src, &cmds[5], "task_1").expect("bg can split");
    assert!(split_bg.contains("let task_1 = bg(\"courtyard\").time(600ms)\ntask_1.await()"));
}
