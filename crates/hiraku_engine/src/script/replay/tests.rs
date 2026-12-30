
use super::*;
use std::collections::BTreeMap;

fn point(signature: &str) -> ReplayPoint {
    ReplayPoint {
        script: "memory://scene.hks".into(),
        signature: signature.into(),
    }
}

#[test]
fn ordered_inputs_and_per_line_dialogues_roundtrip() {
    let mut journal = ReplayJournal::new("memory://entry.hks".into(), 123);
    journal.input(InputKind::Random, point("rand(0,10)"), StoredValue::Int(3));
    journal.input(
        InputKind::Choice,
        point("alice|bob"),
        StoredValue::String("bob".into()),
    );
    for line in ["a", "b", "c", "d"] {
        journal.dialogue(&point(line)).expect("record dialogue");
    }
    journal.input(InputKind::Time, point("time()"), StoredValue::Float(12.5));
    journal.complete = true;
    journal.destination = Some(point("pending choice"));

    assert_eq!(journal.version, JOURNAL_VERSION);
    assert_eq!(journal.events.len(), 7);
    for idx in 2..6 {
        assert!(matches!(
            journal.events.get(idx),
            Some(ReplayEvent::Dialogue { count: 1, .. })
        ));
    }

    let data = hiraku_script::hson::to_vec(&journal).expect("encode journal");
    let restored: ReplayJournal = hiraku_script::hson::from_slice(&data).expect("decode journal");
    assert_eq!(journal, restored);

    let mut replay = restored.playback().expect("complete history");
    assert_eq!(replay.verified_event_end(), 0);
    assert_eq!(
        replay
            .input(InputKind::Random, &point("rand(0,10)"))
            .expect("random"),
        StoredValue::Int(3)
    );
    assert!(replay.input(InputKind::Time, &point("time()")).is_err());
    assert_eq!(replay.verified_event_end(), 1);
    assert_eq!(
        replay
            .input(InputKind::Choice, &point("alice|bob"))
            .expect("choice"),
        StoredValue::String("bob".into())
    );
    for (idx, line) in ["a", "b", "c", "d"].into_iter().enumerate() {
        assert!(!replay.next_is_legacy_dialogue_run());
        assert!(!replay.is_in_legacy_dialogue_run());
        assert_eq!(replay.legacy_run_start_event_index(), None);
        replay.dialogue(&point(line)).expect("same dialogue");
        assert_eq!(replay.verified_event_end(), 3 + idx);
    }
    assert!(replay.finish(&point("pending choice")).is_err());
    replay
        .input(InputKind::Time, &point("time()"))
        .expect("time");
    replay
        .finish(&point("pending choice"))
        .expect("exact destination");
}

#[test]
fn per_line_dialogue_detects_first_line_mismatch_immediately() {
    let mut journal = ReplayJournal::new("memory://entry.hks".into(), 7);
    for line in ["a", "b", "c"] {
        journal.dialogue(&point(line)).expect("record dialogue");
    }
    journal.complete = true;

    let mut cursor = journal.playback().expect("playback");
    cursor.dialogue(&point("a")).expect("line a matches");
    assert_eq!(cursor.verified_event_end(), 1);

    let err = cursor
        .dialogue(&point("b_edited"))
        .expect_err("line b mismatch must fail immediately");
    assert!(matches!(err, ReplayError::Diverged { event: 1, .. }));
    assert_eq!(cursor.verified_event_end(), 1);
    assert!(!cursor.is_in_legacy_dialogue_run());
}

#[test]
fn legacy_compressed_dialogue_run_tracks_run_start_and_plays_back() {
    let mut digest = String::new();
    for line in ["a", "b", "c"] {
        digest = extend_digest(&digest, &point(line)).expect("legacy digest");
    }
    let mut journal = ReplayJournal::new("memory://entry.hks".into(), 99);
    journal.input(InputKind::Choice, point("choice0"), StoredValue::Int(0));
    journal.events.push(ReplayEvent::Dialogue { count: 3, digest });
    journal.input(InputKind::Time, point("time()"), StoredValue::Float(1.0));
    journal.destination = Some(point("end"));
    journal.complete = true;

    // Wire roundtrip of legacy count > 1 event.
    let bytes = hiraku_script::hson::to_vec(&journal).expect("encode legacy journal");
    let restored: ReplayJournal = hiraku_script::hson::from_slice(&bytes).expect("decode legacy");
    assert_eq!(journal, restored);

    // Successful playback across legacy run.
    let mut cursor = restored.playback().expect("playback");
    cursor
        .input(InputKind::Choice, &point("choice0"))
        .expect("choice0");
    assert_eq!(cursor.verified_event_end(), 1);
    assert!(cursor.next_is_legacy_dialogue_run());
    assert!(!cursor.is_in_legacy_dialogue_run());
    assert_eq!(cursor.legacy_run_start_event_index(), None);

    cursor.dialogue(&point("a")).expect("line a");
    assert_eq!(cursor.verified_event_end(), 1);
    assert!(!cursor.next_is_legacy_dialogue_run());
    assert!(cursor.is_in_legacy_dialogue_run());
    assert_eq!(cursor.legacy_run_start_event_index(), Some(1));

    cursor.dialogue(&point("b")).expect("line b");
    assert_eq!(cursor.verified_event_end(), 1);
    assert!(cursor.is_in_legacy_dialogue_run());
    assert_eq!(cursor.legacy_run_start_event_index(), Some(1));

    // Diverged final line keeps verified_event_end and run start at event 1.
    let mut diverged = cursor.clone();
    let err = diverged
        .dialogue(&point("c_edited"))
        .expect_err("legacy digest mismatch");
    assert!(matches!(err, ReplayError::Diverged { event: 1, .. }));
    assert_eq!(diverged.verified_event_end(), 1);
    assert!(diverged.is_in_legacy_dialogue_run());
    assert_eq!(diverged.legacy_run_start_event_index(), Some(1));

    // Original cursor finishes the legacy run cleanly.
    cursor.dialogue(&point("c")).expect("line c");
    assert_eq!(cursor.verified_event_end(), 2);
    assert!(!cursor.is_in_legacy_dialogue_run());
    assert_eq!(cursor.legacy_run_start_event_index(), None);
    cursor.input(InputKind::Time, &point("time()")).expect("time");
    cursor.finish(&point("end")).expect("destination");
}

#[test]
fn anchor_and_playback_from_verify_prefix_and_reject_tampering() {
    let mut journal = ReplayJournal::new("memory://chapter01.hks".into(), 555);
    journal.dialogue(&point("line1")).expect("line1");
    journal.input(
        InputKind::Native,
        point("native"),
        StoredValue::Map(BTreeMap::from([
            ("flag".into(), StoredValue::Bool(true)),
            ("dur".into(), StoredValue::Duration(hiraku_script::ScriptDuration::from_nanos(42))),
            ("list".into(), StoredValue::Array(vec![StoredValue::UInt(9), StoredValue::Float(1.5)])),
        ])),
    );
    let anchor = journal.anchor();
    assert_eq!(anchor.event_index, 2);

    // Anchor serializes cleanly through both HSON and BHSON.
    let hson = hiraku_script::hson::to_vec(&anchor).expect("encode hson anchor");
    assert_eq!(
        hiraku_script::hson::from_slice::<ReplayAnchor>(&hson).expect("decode hson anchor"),
        anchor
    );
    let bhson = hiraku_script::bhson::to_vec(&anchor).expect("encode bhson anchor");
    assert_eq!(
        hiraku_script::bhson::from_slice::<ReplayAnchor>(&bhson).expect("decode bhson anchor"),
        anchor
    );

    // Saving immediately at the anchor (no suffix events yet) is valid.
    journal.complete = true;
    journal.destination = Some(point("chapter02_first"));
    let immediate = journal
        .playback_from(&anchor)
        .expect("anchor at journal end");
    assert!(immediate.exhausted());
    assert_eq!(immediate.verified_event_end(), 2);
    immediate
        .finish(&point("chapter02_first"))
        .expect("immediate destination");

    // Appending later events keeps the earlier anchor valid.
    journal.dialogue(&point("chapter02_first")).expect("c2_1");
    journal.input(InputKind::Choice, point("c2_choice"), StoredValue::Int(1));
    journal.destination = Some(point("chapter02_after"));

    let mut local = journal.playback_from(&anchor).expect("local playback");
    assert_eq!(local.verified_event_end(), 2);
    local.dialogue(&point("chapter02_first")).expect("c2_1");
    assert_eq!(
        local
            .input(InputKind::Choice, &point("c2_choice"))
            .expect("c2_choice"),
        StoredValue::Int(1)
    );
    local.finish(&point("chapter02_after")).expect("finish");

    // Tampered prefix digest is rejected.
    let mut bad_digest = anchor.clone();
    bad_digest.prefix_digest[0] ^= 0x01;
    assert!(matches!(
        journal.playback_from(&bad_digest),
        Err(ReplayError::InvalidAnchor(_))
    ));

    // Out-of-bounds event index is rejected.
    let oob = ReplayAnchor {
        event_index: (journal.events.len() + 1) as u64,
        prefix_digest: anchor.prefix_digest,
    };
    assert!(matches!(
        journal.playback_from(&oob),
        Err(ReplayError::InvalidAnchor(_))
    ));

    // Modified random_seed invalidates the anchor.
    let mut wrong_seed = journal.clone();
    wrong_seed.random_seed ^= 1;
    assert!(matches!(
        wrong_seed.playback_from(&anchor),
        Err(ReplayError::InvalidAnchor(_))
    ));

    // Modified entry_script invalidates the anchor.
    let mut wrong_entry = journal.clone();
    wrong_entry.entry_script = "memory://other.hks".into();
    assert!(matches!(
        wrong_entry.playback_from(&anchor),
        Err(ReplayError::InvalidAnchor(_))
    ));

    // Tampered prefix event invalidates the anchor.
    let mut tampered = ReplayJournal::new(journal.entry_script.clone(), journal.random_seed);
    tampered.dialogue(&point("line1_edited")).expect("edited");
    for event in journal.events.iter().skip(1) {
        tampered.events.push(event.clone());
    }
    tampered.complete = true;
    assert!(matches!(
        tampered.playback_from(&anchor),
        Err(ReplayError::InvalidAnchor(_))
    ));

    // Incomplete journal and unsupported version are rejected before anchor use.
    let mut incomplete = journal.clone();
    incomplete.complete = false;
    assert!(matches!(
        incomplete.playback_from(&anchor),
        Err(ReplayError::Incomplete)
    ));
    let mut wrong_version = journal.clone();
    wrong_version.version += 1;
    assert!(matches!(
        wrong_version.playback_from(&anchor),
        Err(ReplayError::Version(_))
    ));
}

#[test]
fn verified_prefix_recomputes_random_count_and_preserves_metadata() {
    let mut journal = ReplayJournal::new("memory://entry.hks".into(), 2026);
    journal.complete = true;

    journal.destination = Some(point("r0"));
    let r0 = journal.random_int(0, 10_000);
    let anchor_after_r0 = journal.anchor();

    journal.dialogue(&point("after_r0")).expect("dialogue");

    journal.destination = Some(point("r1"));
    let r1 = journal.random_int(0, 10_000);

    journal.destination = Some(point("r2"));
    let _r2 = journal.random_int(0, 10_000);

    assert_eq!(journal.events.random_count(), 3);

    // Truncate to after dialogue (1 random draw in prefix, 2 discarded).
    let mut prefix = journal
        .verified_prefix(2, Some(point("r1_retry")))
        .expect("verified prefix");
    assert_eq!(prefix.version, journal.version);
    assert_eq!(prefix.entry_script, journal.entry_script);
    assert_eq!(prefix.random_seed, journal.random_seed);
    assert!(prefix.complete);
    assert_eq!(prefix.destination, Some(point("r1_retry")));
    assert_eq!(prefix.events.len(), 2);
    assert_eq!(prefix.events.random_count(), 1);
    assert_eq!(
        prefix.events.get(0),
        Some(&ReplayEvent::Input {
            kind: InputKind::Random,
            point: point("r0"),
            value: StoredValue::Int(r0),
        })
    );

    // Earlier anchor remains valid on the truncated prefix!
    assert!(prefix.playback_from(&anchor_after_r0).is_ok());

    // Next random draw from truncated prefix reproduces ordinal 1 (r1), not ordinal 3!
    let next_draw = prefix.random_int(0, 10_000);
    assert_eq!(next_draw, r1);
    assert_eq!(prefix.events.random_count(), 2);

    // Never flips complete = false to true.
    let mut partial = journal.clone();
    partial.complete = false;
    let partial_prefix = partial.verified_prefix(1, None).expect("partial prefix");
    assert!(!partial_prefix.complete);

    // Rejects out-of-bounds end.
    assert!(matches!(
        journal.verified_prefix(journal.events.len() + 1, None),
        Err(ReplayError::InvalidPrefix { .. })
    ));
}

#[test]
fn two_phase_cursor_peek_never_advances_until_committed() {
    let mut journal = ReplayJournal::new("memory://entry.hks".into(), 77);
    journal.dialogue(&point("d0")).expect("d0");
    journal.input(InputKind::Choice, point("c1"), StoredValue::Int(2));
    journal.dialogue(&point("d2")).expect("d2");
    journal.destination = Some(point("dest"));
    journal.complete = true;

    let mut cursor = journal.playback().expect("playback");

    // Peek dialogue without committing leaves cursor at event 0.
    let pending_d0 = cursor.peek_dialogue(&point("d0")).expect("peek d0");
    assert!(pending_d0.completes_event());
    assert_eq!(cursor.verified_event_end(), 0);
    assert!(cursor.peek_dialogue(&point("wrong")).is_err());
    assert_eq!(cursor.verified_event_end(), 0);

    // Commit advances to event 1.
    cursor.commit_dialogue(pending_d0);
    assert_eq!(cursor.verified_event_end(), 1);

    // Peek input without committing leaves cursor at event 1 (e.g. if validation/resume fails).
    let choice_val = cursor
        .peek_input(InputKind::Choice, &point("c1"))
        .expect("peek c1");
    assert_eq!(choice_val, StoredValue::Int(2));
    assert_eq!(cursor.verified_event_end(), 1);

    // Failed peek leaves cursor untouched.
    assert!(cursor.peek_input(InputKind::UiResult, &point("c1")).is_err());
    assert_eq!(cursor.verified_event_end(), 1);

    // ReplayProgress built before committing captures verified_event_end == 1.
    let progress = cursor.progress(Some(point("c1_edited")));
    assert_eq!(progress, ReplayProgress::at(1, Some(point("c1_edited"))));
    let rebuilt = progress.build_journal(&journal).expect("rebuild prefix");
    assert_eq!(rebuilt.events.len(), 1);
    assert_eq!(rebuilt.destination, Some(point("c1_edited")));

    // Committing advances cleanly.
    cursor.commit_input();
    assert_eq!(cursor.verified_event_end(), 2);

    // Speculative clone does not mutate original cursor on divergence.
    let mut speculative = cursor.clone();
    assert!(speculative.dialogue(&point("wrong")).is_err());
    assert_eq!(cursor.verified_event_end(), 2);

    let pending_d2 = cursor.peek_dialogue(&point("d2")).expect("peek d2");
    cursor.commit_dialogue(pending_d2);
    assert!(cursor.exhausted());
    cursor.finish(&point("dest")).expect("finish");
}

#[test]
fn random_draws_restore_from_seed_and_recorded_ordinal() {
    let mut journal = ReplayJournal::new("memory://alice.hks".into(), 42);
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..32 {
        journal.destination = Some(point("random:2,4"));
        seen.insert(journal.random_int(2, 4));
    }
    assert_eq!(seen, std::collections::BTreeSet::from([2, 3]));
    let bytes = hiraku_script::hson::to_vec(&journal).expect("journal serializes");
    let mut restored: ReplayJournal =
        hiraku_script::hson::from_slice(&bytes).expect("journal restores");
    for _ in 0..32 {
        journal.destination = Some(point("random:2,4"));
        restored.destination = journal.destination.clone();
        assert_eq!(journal.random_int(2, 4), restored.random_int(2, 4));
    }
    assert!(journal.events.iter().all(|event| matches!(
        event,
        ReplayEvent::Input {
            kind: InputKind::Random,
            ..
        }
    )));
}
#[test]
fn changed_dialogue_and_partial_histories_are_not_silently_accepted() {
    let mut journal = ReplayJournal::new("memory://entry.hks".into(), 0);
    assert!(matches!(journal.playback(), Err(ReplayError::Incomplete)));
    journal.dialogue(&point("alice")).expect("record");
    journal.complete = true;
    assert!(
        journal
            .playback()
            .expect("history")
            .dialogue(&point("bob"))
            .is_err()
    );
    journal.version += 1;
    assert!(matches!(journal.playback(), Err(ReplayError::Version(_))));
}

#[test]
fn incremental_anchor_matches_prefix_semantics_and_legacy_v1_fallback() {
    let mut journal = ReplayJournal::new("memory://chapter.hks".into(), 9001);
    journal.complete = true;
    let mut anchors = Vec::new();
    anchors.push(journal.anchor());
    for i in 0..100usize {
        if i % 10 == 3 {
            journal.input(
                InputKind::Choice,
                point(&format!("choice_{i}")),
                StoredValue::Int((i % 3) as i64),
            );
        } else {
            journal
                .dialogue(&point(&format!("line_{i}")))
                .expect("record dialogue");
        }
        anchors.push(journal.anchor());
    }

    // Every historical anchor matches in O(1) via `matches_anchor` and `playback_from`.
    for (idx, anchor) in anchors.iter().enumerate() {
        assert_eq!(anchor.event_index, idx as u64);
        assert!(journal.matches_anchor(anchor));
        assert!(journal.playback_from(anchor).is_ok());
    }

    // Fork at index 50 and diverge: anchors <= 50 remain valid, anchors > 50 must fail.
    let mut diverged = journal.verified_prefix(50, None).expect("prefix 50");
    diverged
        .dialogue(&point("diverged_line_50"))
        .expect("diverge");
    for (idx, anchor) in anchors.iter().enumerate() {
        let should_match = idx <= 50;
        assert_eq!(
            diverged.matches_anchor(anchor),
            should_match,
            "matches_anchor mismatch at prefix {idx}"
        );
        assert_eq!(
            diverged.playback_from(anchor).is_ok(),
            should_match,
            "playback_from mismatch at prefix {idx}"
        );
    }

    // Legacy v1 anchors stored in older save files remain accepted by `playback_from`.
    let legacy_anchor = ReplayAnchor {
        event_index: 50,
        prefix_digest: journal.legacy_prefix_digest_v1(50),
    };
    assert_ne!(legacy_anchor.prefix_digest, anchors[50].prefix_digest);
    assert!(journal.playback_from(&legacy_anchor).is_ok());
    assert!(diverged.playback_from(&legacy_anchor).is_ok());

    let legacy_after_fork = ReplayAnchor {
        event_index: 51,
        prefix_digest: journal.legacy_prefix_digest_v1(51),
    };
    assert!(journal.playback_from(&legacy_after_fork).is_ok());
    assert!(diverged.playback_from(&legacy_after_fork).is_err());
}
