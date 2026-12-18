use std::{borrow::Cow, collections::BTreeMap};

use hiraku_script::bhson;
use serde::{Deserialize, Serialize};

use super::{StorageError, snapshots};
use crate::state::{CURRENT_SAVE_VERSION, DialogueSnapshot, MountedUiOverlay, RngState, SaveCheckpoint, SaveGameData, SavedInput, SceneSnapshot, };

const MAGIC: &[u8; 6] = b"HKEXEC";
const VERSION: u16 = 1;
// The sections have the same layout, but this envelope forbids replacing a
// lost partial-exit frame with an input-journal endpoint. Keep the bit outside
// the presentation section so that it survives damage to that section itself.
const CHECKPOINT_REQUIRED: u16 = 1 << 15;
const HEADER: usize = 32;
const MAX_BYTES: usize = hiraku_storage::MAX_READ_BYTES;
pub(super) const BHSON_LIMITS: bhson::Limits = bhson::Limits {
    max_bytes: MAX_BYTES,
    max_depth: bhson::Limits::DEFAULT.max_depth,
    max_values: 8_388_608,
};

// All sections use BHSON. Independent framing keeps a damaged VM checkpoint
// from hiding the complete replay journal needed to reconstruct the session.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Presentation<'a> {
    dialogue_history: Cow<'a, [DialogueSnapshot]>,
    #[serde(default)]
    seek_cursor: crate::state::SeekCursor,
    random_seed: u64,
    rng_state: Cow<'a, Option<RngState>>,
    time_seed: i64,
    checkpoint: Cow<'a, Option<SaveCheckpoint>>,
    input_log: Cow<'a, [SavedInput]>,
    scene: Cow<'a, SceneSnapshot>,
    pending_ui_screen: Cow<'a, Option<String>>,
    pending_ui_arguments: Cow<'a, [crate::script::ui::UiPayload]>,
    ui_registry: Cow<'a, BTreeMap<String, String>>,
    mounted_ui_overlays: Cow<'a, BTreeMap<String, MountedUiOverlay>>,
}

#[cfg(target_arch = "wasm32")]
#[derive(Serialize, Deserialize)]
pub(crate) struct PreparedExecution {
    replay: Option<crate::script::replay::ReplayJournal>,
    state: Presentation<'static>,
    snapshots: snapshots::PreparedSnapshots,
}

#[cfg(target_arch = "wasm32")]
impl PreparedExecution {
    pub(crate) fn from_save(data: SaveGameData) -> Result<Self, StorageError> {
        let SaveGameData {
            history_records, dialogue_history, replay, thumbnail_png: _, version: _,
            seek_cursor, seek_points,
            resume_script: _, random_seed, rng_state, time_seed, checkpoint, input_log,
            scene, vm_snapshot, pending_ui_screen, pending_ui_arguments, ui_registry,
            mounted_ui_overlays, entry_baseline,
        } = data;
        Ok(Self {
            replay,
            snapshots: snapshots::prepare(vm_snapshot, entry_baseline, history_records, seek_points)?,
            state: Presentation {
                dialogue_history: Cow::Owned(dialogue_history),
                seek_cursor,
                random_seed,
                rng_state: Cow::Owned(rng_state),
                time_seed,
                checkpoint: Cow::Owned(checkpoint),
                input_log: Cow::Owned(input_log),
                scene: Cow::Owned(scene),
                pending_ui_screen: Cow::Owned(pending_ui_screen),
                pending_ui_arguments: Cow::Owned(pending_ui_arguments),
                ui_registry: Cow::Owned(ui_registry),
                mounted_ui_overlays: Cow::Owned(mounted_ui_overlays),
            },
        })
    }

    pub(crate) fn encode(&self) -> Result<Vec<u8>, StorageError> {
        frame([
            bhson::to_vec_with_limits(&self.replay, BHSON_LIMITS).map_err(invalid)?,
            bhson::to_vec_with_limits(&self.state, BHSON_LIMITS).map_err(invalid)?,
            self.snapshots.encode()?,
        ], !self.state.scene.actor_exits.is_empty())
    }
}

fn invalid(error: impl std::fmt::Display) -> StorageError {
    StorageError::InvalidSave(format!("invalid execution payload: {error}"))
}

pub(super) fn encode(data: &SaveGameData) -> Result<Vec<u8>, StorageError> {
    let replay = bhson::to_vec_with_limits(&data.replay, BHSON_LIMITS).map_err(invalid)?;
    let state = bhson::to_vec_with_limits(&Presentation {
        dialogue_history: Cow::Borrowed(&data.dialogue_history),
        seek_cursor: data.seek_cursor,
        random_seed: data.random_seed,
        rng_state: Cow::Borrowed(&data.rng_state),
        time_seed: data.time_seed,
        checkpoint: Cow::Borrowed(&data.checkpoint),
        input_log: Cow::Borrowed(&data.input_log),
        scene: Cow::Borrowed(&data.scene),
        pending_ui_screen: Cow::Borrowed(&data.pending_ui_screen),
        pending_ui_arguments: Cow::Borrowed(&data.pending_ui_arguments),
        ui_registry: Cow::Borrowed(&data.ui_registry),
        mounted_ui_overlays: Cow::Borrowed(&data.mounted_ui_overlays),
    }, BHSON_LIMITS).map_err(invalid)?;
    let snapshots = snapshots::encode(
        &data.vm_snapshot,
        data.entry_baseline.as_ref(),
        &data.history_records,
        &data.seek_points,
    )?;
    frame([replay, state, snapshots], !data.scene.actor_exits.is_empty())
}

fn frame(sections: [Vec<u8>; 3], checkpoint_required: bool) -> Result<Vec<u8>, StorageError> {
    let sections = sections.each_ref().map(Vec::as_slice);
    let size = sections.iter().try_fold(HEADER, |size, bytes| {
        size.checked_add(bytes.len()).filter(|size| *size <= MAX_BYTES)
            .ok_or_else(|| invalid("byte budget exceeded"))
    })?;
    let mut payload = Vec::with_capacity(size);
    payload.extend_from_slice(MAGIC);
    let format = VERSION | if checkpoint_required { CHECKPOINT_REQUIRED } else { 0 };
    payload.extend_from_slice(&format.to_le_bytes());
    for section in sections {
        payload.extend_from_slice(&(section.len() as u64).to_le_bytes());
    }
    for section in sections {
        payload.extend_from_slice(section);
    }
    Ok(payload)
}

fn sections(payload: &[u8]) -> Result<([&[u8]; 3], bool), StorageError> {
    if payload.len() < HEADER || payload.len() > MAX_BYTES || &payload[..6] != MAGIC {
        return Err(invalid("missing header or byte budget exceeded"));
    }
    let version = u16::from_le_bytes(payload[6..8].try_into().expect("checked header"));
    if version & !CHECKPOINT_REQUIRED != VERSION {
        return Err(invalid(format!("unsupported execution version {version}")));
    }
    let mut result = [&[][..]; 3];
    let mut offset = HEADER;
    for (index, section) in result.iter_mut().enumerate() {
        let start = 8 + index * 8;
        let length = u64::from_le_bytes(payload[start..start + 8].try_into().expect("checked header"));
        let length = usize::try_from(length).map_err(invalid)?;
        let end = offset.checked_add(length).ok_or_else(|| invalid("section length overflow"))?;
        *section = payload.get(offset..end).ok_or_else(|| invalid("truncated section"))?;
        offset = end;
    }
    if offset != payload.len() {
        return Err(invalid("trailing section data"));
    }
    Ok((result, version & CHECKPOINT_REQUIRED != 0))
}

pub(super) fn decode(
    version: u32,
    resume_script: String,
    payload: &[u8],
) -> Result<SaveGameData, StorageError> {
    let ([replay, presentation, snapshots], checkpoint_required) = sections(payload)?;
    let replay: Option<crate::script::replay::ReplayJournal> =
        bhson::from_slice_with_limits(replay, BHSON_LIMITS).map_err(invalid)?;
    let replayable = replay.as_ref().is_some_and(|journal| journal.playback().is_ok());
    let compatible = version == CURRENT_SAVE_VERSION;
    if !compatible && !replayable {
        return Err(StorageError::InvalidSave(format!(
            "save format version {version} is incompatible with runtime version {CURRENT_SAVE_VERSION}; no supported session replay is available, so this save was not loaded"
        )));
    }
    let state: Presentation<'static> = match bhson::from_slice_with_limits(presentation, BHSON_LIMITS) {
        Ok(state) => state,
        Err(error) if checkpoint_required => return Err(invalid(format!(
            "saved actor exit requires intact presentation; journal recovery would lose its elapsed time: {error}"
        ))),
        Err(_) if replayable => return Ok(SaveGameData {
            version, resume_script, replay, ..Default::default()
        }),
        Err(error) => return Err(invalid(error)),
    };
    if checkpoint_required && state.scene.actor_exits.is_empty() {
        return Err(invalid("saved actor exit is missing from its checkpoint presentation"));
    }
    let (vm_snapshot, entry_baseline, history_records, seek_points) = if compatible {
        match snapshots::decode(snapshots) {
            Ok(saved) => saved,
            Err(_) if replayable => Default::default(),
            Err(error) => return Err(error),
        }
    } else {
        Default::default()
    };
    if !history_records.is_empty() && history_records.len() != state.dialogue_history.len() {
        return Err(invalid("history checkpoint and dialogue tables do not match"));
    }
    let seek_cursor = if vm_snapshot.is_some() {
        if state.seek_cursor.count != seek_points.len() {
            return Err(invalid("seek cursor and checkpoint trail do not match"));
        }
        state.seek_cursor
    } else { Default::default() };
    let mut scene = state.scene.into_owned();
    validate_scene(&scene)?;
    scene.input_mode.clamp_playback();
    Ok(SaveGameData {
        version,
        resume_script,
        replay,
        history_records,
        seek_points,
        seek_cursor,
        vm_snapshot,
        entry_baseline,
        dialogue_history: state.dialogue_history.into_owned(),
        random_seed: state.random_seed,
        rng_state: state.rng_state.into_owned(),
        time_seed: state.time_seed,
        checkpoint: state.checkpoint.into_owned(),
        input_log: state.input_log.into_owned(),
        scene,
        pending_ui_screen: state.pending_ui_screen.into_owned(),
        pending_ui_arguments: state.pending_ui_arguments.into_owned(),
        ui_registry: state.ui_registry.into_owned(),
        mounted_ui_overlays: state.mounted_ui_overlays.into_owned(),
        ..Default::default()
    })
}

fn validate_picture_shader(
    picture: &crate::scene::pictures::PictureState,
) -> Result<(), StorageError> {
    if let Some(shader) = &picture.shader {
        shader.validate().map_err(invalid)?;
    }
    for previous in &picture.previous {
        validate_picture_shader(previous)?;
    }
    Ok(())
}

pub(super) fn validate_scene(scene: &SceneSnapshot) -> Result<(), StorageError> {
    scene.post_process.validate().map_err(invalid)?;
    scene.layer_shaders.validate().map_err(invalid)?;
    for picture in scene.pictures.values() {
        validate_picture_shader(picture)?;
    }
    if let Some(stage) = &scene.spatial_stage {
        stage.validate().map_err(invalid)?;
    }
    for movie in &scene.movies {
        movie.validate().map_err(invalid)?;
    }
    for blur in scene.actor_blurs.values() {
        blur.validate().map_err(invalid)?;
    }
    for tint in scene.actor_tints.values() {
        tint.validate().map_err(invalid)?;
    }
    for grade in scene.actor_color_grades.values() {
        grade.validate().map_err(invalid)?;
    }
    scene.camera.views.validate().map_err(invalid)?;
    scene.camera.timelines.validate().map_err(invalid)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_section_lengths_and_corruption_do_not_hide_complete_replay() {
        let mut data = SaveGameData::default();
        let mut journal = crate::script::replay::ReplayJournal::recording("alice.hks".into());
        journal.destination = Some(crate::script::replay::ReplayPoint {
            script: "alice.hks".into(), signature: "dialogue:alice".into(),
        });
        data.replay = Some(journal);
        let encoded = encode(&data).expect("encode");
        for length in [0, HEADER - 1, encoded.len() - 1] {
            assert!(decode(data.version, "alice.hks".into(), &encoded[..length]).is_err());
        }
        let mut overflow = encoded.clone();
        overflow[8..16].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(decode(data.version, "alice.hks".into(), &overflow).is_err());
        for section in [1, 2] {
            let mut damaged = encoded.clone();
            let start = sections(&encoded).expect("sections").0[section].as_ptr() as usize
                - encoded.as_ptr() as usize;
            damaged[start] ^= 0xff;
            let restored = decode(data.version, "alice.hks".into(), &damaged).expect("complete replay survives");
            assert!(restored.vm_snapshot.is_none());
            assert_eq!(restored.replay, data.replay);
            crate::script::story::ScriptBootstrap::from_save(&restored).expect("replay can restore");
            let mut without_replay = SaveGameData::default();
            without_replay.scene = data.scene.clone();
            let mut invalid = encode(&without_replay).expect("encode without replay");
            let base = sections(&invalid).expect("sections").0[section].as_ptr() as usize
                - invalid.as_ptr() as usize;
            invalid[base] ^= 0xff;
            assert!(decode(data.version, "alice.hks".into(), &invalid).is_err());
        }

        data.scene.actor_exits.insert("alice".into(), crate::state::ActorExitSnapshot {
            from_alpha: 1.0, elapsed: std::time::Duration::from_millis(250),
            duration: std::time::Duration::from_secs(1), easing: crate::script::animation::Easing::EaseIn,
            placement: crate::state::ActorPlacementSnapshot {
                current: crate::state::ActorPoseSnapshot { position: [0.0; 2], scale: 1.0, rotation: [0.0, 0.0, 0.0, 1.0] },
                trajectory: None,
            },
        });
        let mut damaged = encode(&data).unwrap();
        let (parts, requires_checkpoint) = sections(&damaged).unwrap();
        assert!(requires_checkpoint);
        let start = parts[1].as_ptr() as usize - damaged.as_ptr() as usize;
        damaged[start] ^= 0xff;
        let error = decode(data.version, "alice.hks".into(), &damaged).unwrap_err();
        assert!(error.to_string().contains("requires intact presentation"), "{error}");
    }
}
