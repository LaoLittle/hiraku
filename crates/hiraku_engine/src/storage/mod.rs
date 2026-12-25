use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use hiraku_script::hson;
use hiraku_storage::BufferedStorage as PlatformStorage;
use prost::Message;
use thiserror::Error;

use crate::{
    proto,
    state::SaveGameData,
    vfs::workspace_base_path,
};

#[cfg(test)]
use crate::state::CURRENT_SAVE_VERSION;

const SAVE_ROOT: &str = "saves";
const SAVE_EXTENSION: &str = "sav";
const SAVE_NAMESPACE: &str = "hiraku.save";
pub(crate) mod profile;
pub(crate) mod ui_queries;
mod payload;
mod task;
pub(crate) use task::StorageTask;
pub(crate) use slots::{PreparedSlotMutation, Publication, SlotDetails, SlotTransfer, prepare_comment, prepare_delete, prepare_transfer};
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use slots::prepare_save;
#[cfg(target_arch = "wasm32")]
pub(crate) use slots::{CachedIndexError, EncodedSlotSave, SaveSlotMetadata, SlotIndex, decode_index_record, prepare_encoded_save, prepare_thumbnail_read};
#[cfg(target_arch = "wasm32")]
pub(crate) use payload::PreparedExecution;
mod runtime;
mod slots;
mod snapshots;
mod user_settings;
pub(crate) use runtime::{
    initialize_runtime_storage, initialize_runtime_storage_for_namespace, poll_runtime_storage,
    storage_ready,
};
pub(crate) use slots::{revision as slots_revision, revision_at as slots_revision_at};
pub(crate) use slots::has_save_thumbnail;
pub(crate) use slots::{load_save_data, thumbnail_from_root, save_slot_exists, save_slot_error};
#[cfg(test)]
pub(crate) use slots::{delete_save_slot, write_save_data_to_root};
pub use user_settings::{AutoVoice, PreferenceChange, ReadingPreferences, UserSettings};
pub(crate) use user_settings::{read_user_settings, read_user_settings_at, write_user_settings};

#[derive(Debug, Error)]
pub enum StorageError {
    #[error(transparent)]
    Backend(#[from] hiraku_storage::StorageError),
    #[error("failed to load HSON data: {0}")]
    HsonData(String),
    #[error("failed to decode save protobuf: {0}")]
    ProstDecode(#[from] prost::DecodeError),
    #[error("invalid save data: {0}")]
    InvalidSave(String),
    #[error("slot name can only contain letters, digits, '-' or '_'")]
    InvalidSlot,
    #[error("save slot `{0}` does not exist")]
    MissingSlot(String),
    #[error("source and destination must be different save slots")]
    SameSlot,
}

static ACTIVE_STORAGE_BASE: std::sync::RwLock<Option<PathBuf>> = std::sync::RwLock::new(None);

pub(crate) fn set_storage_base_path(path: Option<PathBuf>) {
    if let Ok(mut guard) = ACTIVE_STORAGE_BASE.write() {
        *guard = path;
    }
}

pub(crate) fn reset_runtime_storage() {
    set_storage_base_path(None);
    profile::clear_cache();
    slots::clear_cache();
    ui_queries::clear();
    hiraku_storage::initialize_runtime("", Vec::new());
}

pub(crate) fn storage_base_path() -> PathBuf {
    if let Ok(guard) = ACTIVE_STORAGE_BASE.read()
        && let Some(path) = guard.as_ref()
    {
        return path.clone();
    }
    workspace_base_path()
}

pub(crate) fn save_root_path() -> PathBuf {
    storage_base_path().join(SAVE_ROOT)
}

fn save_storage(root: &Path) -> PlatformStorage {
    PlatformStorage::new(root, SAVE_NAMESPACE, SAVE_EXTENSION)
}

#[cfg(test)]
pub(crate) fn encode_save_data(data: &SaveGameData) -> Vec<u8> {
    proto::SaveGameData::try_from(data)
        .expect("encode test save")
        .encode_to_vec()
}

pub(crate) fn decode_save_data(payload: &[u8]) -> Result<SaveGameData, StorageError> {
    if payload.len() > hiraku_storage::MAX_READ_BYTES {
        return Err(StorageError::InvalidSave("save exceeds byte budget".into()));
    }
    proto::SaveGameData::decode(payload)?.try_into()
}

pub(crate) fn encode_save_record(data: &proto::SaveGameData) -> Result<Vec<u8>, StorageError> {
    if data.encoded_len() > hiraku_storage::MAX_READ_BYTES {
        return Err(StorageError::InvalidSave("save exceeds byte budget".into()));
    }
    Ok(data.encode_to_vec())
}

impl TryFrom<&SaveGameData> for proto::SaveGameData {
    type Error = StorageError;

    fn try_from(data: &SaveGameData) -> Result<Self, Self::Error> {
        Ok(Self {
            version: data.version,
            resume_script: data.resume_script.clone(),
            execution_payload: payload::encode(data)?,
        })
    }
}

impl TryFrom<proto::SaveGameData> for SaveGameData {
    type Error = StorageError;

    fn try_from(data: proto::SaveGameData) -> Result<Self, Self::Error> {
        payload::decode(data.version, data.resume_script, &data.execution_payload)
    }
}

#[cfg(test)]
pub(crate) fn roundtrip_scene(scene: &crate::state::SceneSnapshot) -> Result<crate::state::SceneSnapshot, StorageError> {
    let data = SaveGameData { scene: scene.clone(), ..Default::default() };
    let encoded = proto::SaveGameData::try_from(&data)?.encode_to_vec();
    Ok(decode_save_data(&encoded)?.scene)
}

pub(crate) fn sanitize_slot_name(slot: &str) -> Result<&str, StorageError> {
    if slot.is_empty() {
        return Err(StorageError::InvalidSlot);
    }

    if slot
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
    {
        Ok(slot)
    } else {
        Err(StorageError::InvalidSlot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{SceneSnapshot, StoredValue};

    #[test]
    fn save_roundtrip_preserves_retained_movie_frame_and_exit_progress() {
        let movie = crate::scene::MovieSnapshot {
            path: "movies/alice.webm".into(),
            layout: hiraku_video::AlphaLayout::default(),
            position: std::time::Duration::from_nanos(2_000_000_001),
            exit_remaining: Some(std::time::Duration::from_nanos(1)),
            exit_opacity: 0.25,
            movie_instance: None,
            movie_operation: None,
            exit_instances: Vec::new(),
        };
        let mut data = SaveGameData::default();
        data.scene.movies.push(movie.clone());
        let restored = decode_save_data(&encode_save_data(&data)).expect("movie save");
        assert_eq!(restored.scene.movies, vec![movie]);
    }

    #[test]
    fn scene_storage_preserves_instance_identity_and_complete_input_mode() {
        let mut scene = SceneSnapshot::default();
        scene.voice_paused = true;
        scene.printer_visible = true;
        scene.input_mode.fast_forward = true;
        scene.input_mode.auto = true;
        scene.input_mode.permissions.pause = false;
        let mut blur = crate::script::actor_blur::ActorBlur::new(
            0.0,
            8.0,
            crate::script::animation::AnimationSpec::Linear(1.0, false),
            Some(crate::script::story::AnimationId::new(crate::script::story::ScriptRequestId(77))),
        );
        blur.advance(0.25);
        scene.actor_blurs.insert("alice-middle".into(), blur);
        let mut motion = crate::script::actor_motion::ActorMotion::new(
            2,
            crate::script::actor_motion::ActorOffset {
                oscillation: None,
                target: [0.0, 20.0],
                animation: crate::script::animation::AnimationSpec::EaseOut(1.0, false),
            },
            [0.0; 2],
        );
        motion.advance(0.25);
        scene.actor_motions.insert("alice-middle".into(), motion);
        scene
            .character_catalog_names
            .insert("alice-middle".into(), "alice".into());
        scene
            .character_positions
            .insert("alice-middle".into(), [100.0, -20.0]);
        scene
            .character_rotations
            .insert("alice-middle".into(), 40.0);
        let restored = roundtrip_scene(&scene).expect("scene restore");
        assert!(restored.voice_paused);
        assert_eq!(restored.input_mode, scene.input_mode);
        assert!(restored.printer_visible);
        assert_eq!(
            restored.character_catalog_names,
            scene.character_catalog_names
        );
        assert_eq!(restored.character_positions, scene.character_positions);
        assert_eq!(restored.character_rotations, scene.character_rotations);
        let blur = restored
            .actor_blurs
            .get("alice-middle")
            .expect("restored blur");
        assert_eq!(blur.radius, 2.0);
        assert_eq!(blur.elapsed, 0.25);
        assert_eq!(blur.target, 8.0);
        assert_eq!(blur.animation_id, None);
        assert_eq!(restored.actor_motions, scene.actor_motions);
        scene.input_mode.enabled = false;
        let restored = roundtrip_scene(&scene).expect("locked scene restore");
        scene.input_mode.clamp_playback();
        assert_eq!(restored.input_mode, scene.input_mode);
        assert!(!restored.input_mode.fast_forward && !restored.input_mode.auto);
        for field in ["input_mode", "printer_visible"] {
            let mut wire = hiraku_script::bhson::parse(
                &hiraku_script::bhson::to_vec(&scene).expect("scene wire"),
            ).expect("parse scene");
            let hiraku_script::hson::HsonValue::Map(fields) = &mut wire else { panic!("scene record") };
            fields.shift_remove(field);
            let malformed = hiraku_script::bhson::encode(&wire).expect("encode incomplete scene");
            assert!(hiraku_script::bhson::from_slice::<SceneSnapshot>(&malformed).is_err());
        }
    }

    use crate::script::{story::{StoryRuntime, StoryRuntimeEvent, compile_story_bytecode}};

    #[test]
    fn new_save_data_defaults_to_the_current_format() {
        assert_eq!(SaveGameData::default().version, CURRENT_SAVE_VERSION);
    }

    #[test]
    fn snapshot_does_not_embed_thumbnail() {
        let data = SaveGameData {
            thumbnail_png: vec![137, 80, 78, 71],
            ..Default::default()
        };
        let restored = decode_save_data(&encode_save_data(&data)).expect("save decodes");
        assert!(restored.thumbnail_png.is_empty());
    }

    #[test]
    fn save_roundtrip_preserves_exact_vm_wait_state() {
        let source = "let name = \"guest\"\n\"save ${name} 🚀\"";
        let bytecode =
            compile_story_bytecode("save_story.hks", source).expect("save story must compile");
        let mut runtime = StoryRuntime::new(bytecode).expect("runtime must initialize");
        assert!(matches!(
            runtime.step().expect("dialogue effect must run"),
            Some(StoryRuntimeEvent::Effect(_))
        ));
        assert!(matches!(
            runtime.step().expect("dialogue wait must run"),
            Some(StoryRuntimeEvent::Wait(_))
        ));
        let snapshot = runtime.snapshot().expect("wait boundary must be saveable");
        let data = SaveGameData {
            version: CURRENT_SAVE_VERSION,
            resume_script: "system.hks".to_string(),
            vm_snapshot: Some(snapshot.clone()),
            pending_ui_screen: Some("ui/title.hks".to_string()),
            pending_ui_arguments: vec![
                crate::script::ui::UiPayload::from_stored(&StoredValue::Map(BTreeMap::from([
                    ("name".into(), StoredValue::String("Alice".to_string())),
                    ("page".into(), StoredValue::Int(3)),
                ]))).unwrap(),
            ],
            ui_registry: BTreeMap::from([(
                "dialogue".to_string(),
                "hdp://main.hdp/ui/dialogue.hks".to_string(),
            )]),
            mounted_ui_overlays: BTreeMap::from([(
                "clock".to_string(),
                crate::state::MountedUiOverlay {
                    component: "clockHud".to_string(),
                    arguments: vec![crate::script::ui::UiPayload::from_stored(
                        &StoredValue::Map(BTreeMap::from([("count".into(), StoredValue::Int(2))])),
                    ).unwrap()],
                },
            )]),
            ..Default::default()
        };

        let restored = decode_save_data(&encode_save_data(&data)).unwrap();
        assert_eq!(restored.vm_snapshot, Some(snapshot));
        assert_eq!(
            restored.pending_ui_screen.as_deref(),
            Some("ui/title.hks")
        );
        assert_eq!(restored.pending_ui_arguments, data.pending_ui_arguments);
        assert_eq!(restored.ui_registry, data.ui_registry);
        assert_eq!(restored.mounted_ui_overlays, data.mounted_ui_overlays);
        let restored_bytecode = compile_story_bytecode("save_story.hks", source)
            .expect("saved Unicode story must compile again");
        StoryRuntime::restore(
            restored_bytecode,
            restored
                .vm_snapshot
                .expect("roundtrip must retain the VM snapshot"),
        )
        .expect("Unicode byte offsets must remain valid while restoring");
    }
}
