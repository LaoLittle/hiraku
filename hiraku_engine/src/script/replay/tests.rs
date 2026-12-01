
use super::*;
fn point(signature: &str) -> ReplayPoint {
    ReplayPoint {
        script: "memory://scene.hks".into(),
        signature: signature.into(),
    }
}
#[test]
fn ordered_inputs_and_compressed_dialogues_roundtrip() {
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
    assert_eq!(journal.events.len(), 4);
    let data = hiraku_script::hson::to_vec(&journal).expect("encode journal");
    let restored: ReplayJournal = hiraku_script::hson::from_slice(&data).expect("decode journal");
    assert_eq!(journal, restored);
    let mut replay = restored.playback().expect("complete history");
    assert_eq!(
        replay
            .input(InputKind::Random, &point("rand(0,10)"))
            .expect("random"),
        StoredValue::Int(3)
    );
    assert!(replay.input(InputKind::Time, &point("time()")).is_err());
    assert_eq!(
        replay
            .input(InputKind::Choice, &point("alice|bob"))
            .expect("choice"),
        StoredValue::String("bob".into())
    );
    for line in ["a", "b", "c", "d"] {
        replay.dialogue(&point(line)).expect("same dialogue");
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
