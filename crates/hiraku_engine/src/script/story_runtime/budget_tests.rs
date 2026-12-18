use super::*;

#[test]
fn shared_allowance_bounds_plan_construction_and_survives_each_yield() {
    let code = crate::script::story::compile_story_bytecode("bounded_plan.hks", r#"
        global var built: Int = 0
        let group = seq {
            while built < 40 { built = built + 1 }
            delay().time(1ms)
            built = built + 1
        }
        group.await()
    "#).expect("bounded plan compiles");
    let code = StoryRuntime::new(code).expect("prepare linked program").execution.entry_program();
    for allowance in [1, 3, 17] {
        let mut runtime = StoryRuntime::new(code.clone()).expect("runtime starts");
        let mut previous = 0;
        let mut delays = 0;
        let mut completed = false;
        for _ in 0..4000 {
            let mut remaining = allowance;
            let event = runtime.step_with_budget(&mut remaining).expect("bounded step");
            let built = match runtime.export_global("bounded_plan.built").expect("read progress") {
                Some(Value::Int(value)) => value,
                None => 0,
                other => panic!("unexpected progress {other:?}"),
            };
            assert!(built >= previous && built - previous <= i64::from(allowance),
                "a plan cannot replenish the caller's allowance");
            previous = built;
            match event {
                None => {
                    let bytes = hiraku_script::hson::to_vec(&runtime.snapshot().expect("yield checkpoint"))
                        .expect("serialize partial construction");
                    runtime = StoryRuntime::restore(code.clone(), hiraku_script::hson::from_slice(&bytes)
                        .expect("decode partial construction")).expect("restore exact progress");
                }
                Some(StoryRuntimeEvent::TaskEffect { instance, effect: StoryEffect::Delay { .. }, .. }) => {
                    assert_eq!(built, 41, "budget yield must not publish a partial plan");
                    delays += 1;
                    runtime.complete_task_effect(instance).expect("complete exact delay");
                    assert_eq!(runtime.export_global("bounded_plan.built").unwrap(), Some(Value::Int(41)));
                }
                Some(StoryRuntimeEvent::Completed(_)) => {
                    assert_eq!((built, delays), (41, 1));
                    completed = true;
                    break;
                }
                other => panic!("unexpected bounded plan event {other:?}"),
            }
        }
        assert!(completed, "plan must resume rather than restart after each yield");
    }
}

#[test]
fn completed_operations_and_groups_are_pruned_across_thousands_of_ops_and_goto_while_preserving_live_handles() {
    // 1. Run >10,000 operations + seq groups across 128 dialogue lines so a full
    //    128-entry rollback history is populated, and verify operations,
    //    operation_kinds, completed_groups, and encoded save size stay bounded.
    let source = r#"
        var line: Int = 0
        while line < 128 {
            var op: Int = 0
            while op < 80 {
                delay().time(1ms)
                op += 1
            }
            seq { delay().time(1ms) }.await()
            "Line"
            line += 1
        }
        "Done"
    "#;
    let code = crate::script::story::compile_story_bytecode("endurance.hks", source)
        .expect("endurance story compiles");
    let mut story = StoryRuntime::new(code.clone()).expect("runtime");
    let mut history_entries = Vec::new();
    let mut history_records = Vec::new();
    let mut completed_effects = 0usize;

    for id in 1..=128u64 {
        loop {
            match story.step().expect("step") {
                Some(StoryRuntimeEvent::Wait(_)) => break,
                Some(StoryRuntimeEvent::TaskEffect { instance, .. }) => {
                    story.complete_task_effect(instance).expect("complete");
                    completed_effects += 1;
                }
                Some(_) => {}
                None => panic!("unexpected story end at line {id}"),
            }
        }
        assert!(
            story.operations.is_empty(),
            "completed unreferenced operations must be pruned at dialogue wait (line {id})"
        );
        assert!(
            story.host.context.operation_kinds.is_empty(),
            "dead operation_kinds must be pruned at dialogue wait (line {id})"
        );
        assert!(
            story.completed_groups.is_empty(),
            "dead completed_groups must be pruned at dialogue wait (line {id})"
        );
        let snap = story.snapshot().expect("line snapshot");
        history_entries.push(crate::state::DialogueSnapshot {
            text: format!("Line {id}"),
            ..Default::default()
        });
        history_records.push(crate::state::HistoryRecord {
            id,
            speaker: None,
            checkpoint: Some(std::sync::Arc::new(crate::state::SaveGameData {
                resume_script: "endurance.hks".into(),
                vm_snapshot: Some(snap),
                ..Default::default()
            })),
            text: Vec::new(),
        });
        story.resume(Value::Unit).expect("advance");
    }
    while !matches!(story.step().expect("final step"), Some(StoryRuntimeEvent::Wait(_))) {}
    assert!(completed_effects > 10_000, "executed {completed_effects} ops");
    assert!(
        story.host.context.next_operation > 10_000,
        "next_operation must remain strictly monotonic"
    );
    assert!(story.operations.is_empty());
    assert!(story.host.context.operation_kinds.is_empty());
    assert!(story.completed_groups.is_empty());

    let save = crate::state::SaveGameData {
        resume_script: "endurance.hks".into(),
        vm_snapshot: Some(story.snapshot().expect("final snapshot")),
        dialogue_history: history_entries,
        history_records,
        ..Default::default()
    };
    let encoded = crate::storage::encode_save_data(&save);
    assert!(
        encoded.len() < 1024 * 1024,
        "10,000+ op save with 128 history snapshots must stay under 1 MiB, got {} bytes",
        encoded.len()
    );
    let restored = crate::storage::decode_save_data(&encoded).expect("decode endurance save");
    assert_eq!(restored.history_records.len(), 128);
    StoryRuntime::restore(code, restored.vm_snapshot.expect("vm snapshot")).expect("restore");

    // 2. Verify live handles (local/global operation handles, completed task handles,
    //    and mounted UI overlays) survive pruning, snapshot/restore, and adopt_session.
    let kept_source = r#"
        global var heldOp = delay().time(1ms)
        let keptTask = seq { delay().time(1ms) }
        var i: Int = 0
        while i < 100 {
            delay().time(1ms)
            i += 1
        }
        "Paused"
        heldOp.await()
        keptTask.await()
        "Resumed"
    "#;
    let kept_code = crate::script::story::compile_story_bytecode("kept.hks", kept_source)
        .expect("kept story compiles");
    let mut kept = StoryRuntime::new(kept_code.clone()).expect("kept runtime");
    loop {
        match kept.step().expect("step kept") {
            Some(StoryRuntimeEvent::Wait(_)) => break,
            Some(StoryRuntimeEvent::TaskEffect { instance, .. }) => {
                kept.complete_task_effect(instance).expect("complete kept");
            }
            Some(_) => {}
            None => panic!("unexpected end before pause"),
        }
    }
    assert!(kept.host.context.next_operation > 100);
    // Only `heldOp` (1 operation) and `keptTask` (1 completed group) are still live.
    assert_eq!(kept.operations.len(), 1, "only live global handle remains");
    assert_eq!(kept.host.context.operation_kinds.len(), 1);
    assert_eq!(kept.completed_groups.len(), 1, "only live task handle remains");

    // Snapshot -> restore -> resume must still be able to await both handles!
    let snap = kept.snapshot().expect("kept snapshot");
    let mut restored_kept = StoryRuntime::restore(kept_code.clone(), snap).expect("restore kept");
    restored_kept.resume(Value::Unit).expect("resume after pause");
    while !matches!(
        restored_kept.step().expect("step after restore"),
        Some(StoryRuntimeEvent::Wait(_))
    ) {}

    // Across `adopt_session` (story.goto without session reset), dead operations are
    // pruned while transferred global handles remain valid.
    let mut next_story = StoryRuntime::new(kept_code).expect("next story");
    next_story.transfer_globals(&kept).expect("transfer globals");
    let prev_next_op = kept.host.context.next_operation;
    let _ = next_story.adopt_session(&mut kept, false);
    assert_eq!(next_story.host.context.next_operation, prev_next_op);
    assert_eq!(
        next_story.operations.len(),
        1,
        "transferred global operation handle survives adopt_session"
    );
    assert_eq!(next_story.host.context.operation_kinds.len(), 1);
    assert!(
        next_story.completed_groups.is_empty(),
        "unreachable local task handle is reclaimed on adopt_session"
    );
}

#[test]
fn pruning_at_top_level_preserves_sync_seq_tasks_and_detached_parent_plans_across_threshold() {
    // Crossing PRUNE_THRESHOLD (64) via synchronous `seq { ... }` completions and
    // in-plan cancellations must never prune an un-returned task handle or an
    // operation/child task owned by a parent plan detached in `continue_plan_build`.
    let source = r#"
        global var count: Int = 0
        var i: Int = 0
        while i < 80 {
            let syncTask = seq {
                count = count + 1
            }
            syncTask.await()
            i = i + 1
        }
        let parent = seq {
            let live = delay().time(1ms)
            var j: Int = 0
            while j < 80 {
                let child = seq {
                    count = count + 1
                }
                child.await()
                j = j + 1
            }
            let cancelled = delay().time(1ms)
            cancelled.cancel()
            let afterCancel = seq {
                count = count + 1
            }
            afterCancel.await()
            live.await()
        }
        parent.await()
        "Done"
        parent.await()
        "After"
    "#;
    let code = crate::script::story::compile_story_bytecode("sync_prune.hks", source)
        .expect("sync_prune story compiles");
    let mut story = StoryRuntime::new(code).expect("runtime");
    let mut completed_effects = 0usize;
    let mut reached_wait = false;
    for _ in 0..2000 {
        match story.step().expect("step must not fail with UnknownTask/UnknownOperation") {
            Some(StoryRuntimeEvent::Wait(_)) => {
                reached_wait = true;
                break;
            }
            Some(StoryRuntimeEvent::TaskEffect { instance, .. }) => {
                story.complete_task_effect(instance).expect("complete live delay");
                completed_effects += 1;
            }
            Some(_) => {}
            None => {}
        }
    }
    assert!(reached_wait, "story must reach final dialogue wait");
    assert_eq!(completed_effects, 1, "only the uncancelled live delay executes");
    assert_eq!(
        story.export_global("sync_prune.count").expect("read count"),
        Some(Value::Int(161)),
        "all 80 top-level + 80 nested + 1 post-cancel sync seq blocks must run"
    );
    assert!(
        story.operations.is_empty(),
        "dead operations must still be pruned by the dialogue wait"
    );
    assert!(
        story.completed_groups.len() <= 2,
        "unreachable sync seq groups must be pruned (got {} of 162)",
        story.completed_groups.len()
    );
    // Live in-scope `parent` handle remains awaitable after pruning.
    story.resume(Value::Unit).expect("resume past Done");
    let mut reached_after = false;
    for _ in 0..100 {
        if matches!(
            story.step().expect("re-awaiting live parent must succeed"),
            Some(StoryRuntimeEvent::Wait(_))
        ) {
            reached_after = true;
            break;
        }
    }
    assert!(reached_after, "story must reach After wait");
}
