use std::sync::Arc;
use hiraku_script::{ObjectHeap, bhson};
use serde::{Deserialize, Serialize};

use super::StorageError;
use crate::script::entry_baseline::ScriptEntryBaseline;
use crate::script::story::StoryRuntimeSnapshot;

mod tables;

type SeekPoints = Vec<Arc<crate::state::SaveGameData>>;

#[derive(Serialize, Deserialize)]
pub(crate) struct PreparedSnapshots {
    tables: tables::Tables,
}

impl PreparedSnapshots {
    pub(crate) fn encode(&self) -> Result<Vec<u8>, StorageError> {
        bhson::to_vec_with_limits(&self.tables, crate::storage::payload::BHSON_LIMITS).map_err(|error| {
            StorageError::InvalidSave(format!("failed to encode execution snapshots: {error}"))
        })
    }
}

fn admit_snapshots(
    current: &Option<StoryRuntimeSnapshot>,
    current_baseline: Option<&Arc<ScriptEntryBaseline>>,
    history: &[crate::state::HistoryRecord],
    points: &[Arc<crate::state::SaveGameData>],
) -> Result<(), StorageError> {
    let checkpoints = history.iter().filter_map(|r| r.checkpoint.as_ref()).chain(points);
    for snapshot in current.iter().chain(checkpoints.filter_map(|c| c.vm_snapshot.as_ref())) {
        snapshot.admit_resources().map_err(|error| {
            StorageError::InvalidSave(format!("invalid execution snapshot resources: {error}"))
        })?;
    }
    let mut seen_baselines = std::collections::HashSet::<usize>::new();
    let baselines = current_baseline.into_iter().chain(
        history
            .iter()
            .filter_map(|r| r.checkpoint.as_ref())
            .chain(points)
            .filter_map(|c| c.entry_baseline.as_ref()),
    );
    for baseline in baselines {
        if seen_baselines.insert(Arc::as_ptr(baseline) as usize) {
            baseline.session.admit_resources().map_err(|error| {
                StorageError::InvalidSave(format!("invalid entry baseline resources: {error}"))
            })?;
        }
    }
    Ok(())
}

pub(super) fn encode(
    current: &Option<StoryRuntimeSnapshot>,
    current_baseline: Option<&Arc<ScriptEntryBaseline>>,
    history: &[crate::state::HistoryRecord],
    points: &[Arc<crate::state::SaveGameData>],
) -> Result<Vec<u8>, StorageError> {
    admit_snapshots(current, current_baseline, history, points)?;
    PreparedSnapshots {
        tables: tables::prepare_borrowed(current.as_ref(), current_baseline, history, points)?,
    }
    .encode()
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn prepare(
    current: Option<StoryRuntimeSnapshot>,
    current_baseline: Option<Arc<ScriptEntryBaseline>>,
    history: Vec<crate::state::HistoryRecord>,
    points: SeekPoints,
) -> Result<PreparedSnapshots, StorageError> {
    admit_snapshots(&current, current_baseline.as_ref(), &history, &points)?;
    Ok(PreparedSnapshots {
        tables: tables::prepare_borrowed(
            current.as_ref(),
            current_baseline.as_ref(),
            &history,
            &points,
        )?,
    })
}

pub(super) fn decode(
    bytes: &[u8],
) -> Result<
    (
        Option<StoryRuntimeSnapshot>,
        Option<Arc<ScriptEntryBaseline>>,
        Vec<crate::state::HistoryRecord>,
        SeekPoints,
    ),
    StorageError,
> {
    let (current, current_baseline, history, points) = tables::decode_restored(bytes)?;
    admit_snapshots(&current, current_baseline.as_ref(), &history, &points)?;
    Ok((current, current_baseline, history, points))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn visit_heaps(
        current: &mut Option<StoryRuntimeSnapshot>,
        history: &mut [crate::state::HistoryRecord],
        points: &mut [std::sync::Arc<crate::state::SaveGameData>],
        visitor: &mut impl FnMut(&mut ObjectHeap),
    ) {
        if let Some(current) = current {
            current.visit_heaps(visitor);
        }
        for checkpoint in history.iter_mut().filter_map(|r| r.checkpoint.as_mut()).chain(points) {
            if let Some(snapshot) = &mut std::sync::Arc::make_mut(checkpoint).vm_snapshot {
                snapshot.visit_heaps(visitor);
            }
        }
    }

    fn fixture() -> StoryRuntimeSnapshot {
        let code = crate::script::story::compile_story_bytecode(
            "alice.hks",
            "struct Player { score: Int }\nglobal var alice: Player = .{ score: 1 }\n\"Ready\"",
        )
        .expect("compile synthetic script");
        let mut runtime = crate::script::story::StoryRuntime::new(code).expect("runtime");
        while let Some(event) = runtime.step().expect("step") {
            if matches!(event, crate::script::story::StoryRuntimeEvent::Wait(_)) {
                break;
            }
        }
        runtime.snapshot().expect("snapshot")
    }

    #[test]
    fn invalid_snapshot_values_return_an_error_instead_of_panicking() {
        let records = vec![crate::state::HistoryRecord {
            id: 1,
            speaker: None,
            checkpoint: None,
            text: vec![hiraku_text::template::LocalizableText {
                key: None,
                source: "Alice".into(),
                context: std::sync::Arc::new(hiraku_text::template::TextSnapshot {
                    values: std::collections::BTreeMap::from([(
                        "score".into(),
                        std::sync::Arc::new(hiraku_text::template::TextValue::Float(f64::NAN)),
                    )]),
                }),
            }],
        }];
        let error = encode(&None, None, &records, &[]).expect_err("non-finite values are invalid");
        assert!(
            error
                .to_string()
                .contains("failed to encode execution snapshots")
        );
        let data = crate::state::SaveGameData {
            history_records: records,
            ..Default::default()
        };
        assert!(crate::proto::SaveGameData::try_from(&data).is_err());
    }

    #[test]
    fn repeated_snapshot_heaps_are_written_once_and_restore_as_shared_generations() {
        let snapshot = fixture();
        let records = (1..=4).map(|id| crate::state::HistoryRecord {
            id,
            speaker: None,
            checkpoint: Some(std::sync::Arc::new(crate::state::SaveGameData {
                resume_script: "alice.hks".into(),
                vm_snapshot: Some(snapshot.clone()),
                ..Default::default()
            })),
            text: Vec::new(),
        }).collect::<Vec<_>>();
        let bytes = encode(&Some(snapshot.clone()), None, &records, &[]).expect("encode snapshots");
        let saved: tables::Tables = bhson::from_slice(&bytes).expect("shared snapshot encoding");
        assert_eq!(
            saved
                .heaps
                .iter()
                .filter(|heap| heap.live_objects() > 0)
                .count(),
            1
        );
        assert!(saved.references.len() > saved.heaps.len());
        let (mut current, _, mut history, mut points) = decode(&bytes).expect("decode");
        assert_eq!(current, Some(snapshot));
        assert_eq!(history.len(), records.len());
        let mut generations = Vec::new();
        visit_heaps(
            &mut current,
            &mut history,
            &mut points,
            &mut |heap| {
                if heap.live_objects() > 0 {
                    generations.push(heap.clone());
                }
            },
        );
        assert_eq!(generations.len(), 5);
        assert!(
            generations
                .iter()
                .all(|heap| heap.shares_snapshot_with(&generations[0]))
        );
        generations[0].allocate(hiraku_script::Value::Int(42)).expect("bounded snapshot mutation");
        assert!(!generations[0].shares_snapshot_with(&generations[1]));
        assert_eq!(
            generations[0].live_objects(),
            generations[1].live_objects() + 1
        );
    }

    #[test]
    fn history_checkpoints_and_translation_contexts_restore_shared_storage() {
        let snapshot = fixture();
        let context = std::sync::Arc::new(hiraku_text::template::TextSnapshot::default());
        let records = (1..=2)
            .map(|id| crate::state::HistoryRecord {
                id,
                speaker: None,
                checkpoint: Some(std::sync::Arc::new(crate::state::SaveGameData {
                    vm_snapshot: Some(snapshot.clone()),
                    resume_script: "alice.hks".into(),
                    ..Default::default()
                })),
                text: vec![hiraku_text::template::LocalizableText {
                    key: Some("greeting".into()),
                    source: "Hello".into(),
                    context: context.clone(),
                }],
            })
            .collect::<Vec<_>>();
        let bytes = encode(&Some(snapshot.clone()), None, &records, &[]).expect("encode history");
        let saved: tables::Tables = bhson::from_slice(&bytes).expect("wire format");
        assert_eq!(saved.text_contexts.len(), 1);
        let (current, _, restored, _) = decode(&bytes).expect("history roundtrip");
        assert_eq!(current, Some(snapshot.clone()));
        assert_eq!(restored.len(), 2);
        for record in &restored {
            let checkpoint = record.checkpoint.as_ref().expect("checkpoint");
            assert_eq!(checkpoint.vm_snapshot, Some(snapshot.clone()));
            assert!(checkpoint.history_records.is_empty());
        }
        assert!(std::sync::Arc::ptr_eq(
            &restored[0].text[0].context,
            &restored[1].text[0].context
        ));
    }

    #[test]
    fn corrupt_reference_tables_are_rejected() {
        let bytes = encode(&Some(fixture()), None, &[], &[]).expect("encode fixture");
        for corruption in 0..3 {
            let mut wire: tables::Tables = bhson::from_slice(&bytes).expect("fixture");
            match corruption {
                0 => {
                    wire.references.pop();
                }
                1 => {
                    wire.references[0] = u32::MAX;
                }
                _ => wire.references.push(0),
            }
            let prepared = PreparedSnapshots { tables: wire };
            assert!(decode(&prepared.encode().expect("corrupted fixture")).is_err());
        }
    }

    #[test]
    fn shared_history_and_seek_checkpoints_encode_once_and_restore_shared() {
        let snapshot = fixture();
        let shared = std::sync::Arc::new(crate::state::SaveGameData {
            resume_script: "alice.hks".into(),
            vm_snapshot: Some(snapshot.clone()),
            seek_cursor: crate::state::SeekCursor {
                count: 1,
                scene: true,
                ..Default::default()
            },
            ..Default::default()
        });
        let records = vec![crate::state::HistoryRecord {
            id: 1,
            speaker: None,
            checkpoint: Some(shared.clone()),
            text: Vec::new(),
        }];
        let points = vec![shared.clone()];
        let bytes = encode(&Some(snapshot), None, &records, &points).expect("encode shared");
        assert_eq!(std::sync::Arc::strong_count(&shared), 3);
        let (_, _, restored_history, restored_points) = decode(&bytes).expect("decode shared");
        assert!(std::sync::Arc::ptr_eq(
            restored_history[0].checkpoint.as_ref().expect("history checkpoint"),
            &restored_points[0],
        ));
    }
}
