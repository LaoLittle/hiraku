use std::collections::BTreeMap;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

pub use crate::{
    input::policy::InputMode,
    scene::{clipping::ClipState, pictures::PictureState, MovieSnapshot},
    script::story::StoryRuntimeSnapshot,
};

pub(crate) const CURRENT_SAVE_VERSION: u32 = 51;


#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum StoredValue {
    Bool(bool),
    Int(i64),
    UInt(u64),
    Float(f64),
    Duration(hiraku_script::ScriptDuration),
    String(String),
    Array(Vec<StoredValue>),
    Map(BTreeMap<String, StoredValue>),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MountedUiOverlay {
    pub component: String,
    pub arguments: Vec<crate::script::ui::UiPayload>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ScriptPosition {
    pub line: Option<usize>,
    pub column: Option<usize>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SaveCheckpoint {
    pub script: String,
    pub ordinal: u64,
    pub kind: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub position: ScriptPosition,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SavedInput {
    pub checkpoint: SaveCheckpoint,
    pub value: StoredValue,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RngState {
    pub state: u64,
    pub stream: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ChoiceOption {
    pub text: String,
    pub value: StoredValue,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ImageLayerSnapshot {
    pub path: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SpriteSnapshot {
    pub id: String,
    pub path: String,
    pub x: f32,
    pub y: f32,
    #[serde(default)]
    pub layer: f32,
    pub scale: f32,
    pub alpha: f32,
    #[serde(default)]
    pub rect: Option<[f32; 4]>,
    #[serde(default)]
    pub focused: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AudioSnapshot {
    pub path: String,
    pub volume: f32,
    pub looped: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct AudioGainRamp {
    pub(crate) from: f32,
    pub(crate) to: f32,
    pub(crate) duration: std::time::Duration,
    pub(crate) elapsed: std::time::Duration,
    pub(crate) owner: Option<crate::script::story::EffectInstanceId>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DialogueSnapshot {
    pub speaker: String,
    pub text: String,
    /// Authored voice catalog key, independent of the active audio player.
    #[serde(default)]
    pub voice: String,
    /// Authored rich-text caption for this utterance, not the accumulated page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

impl DialogueSnapshot {
    pub(crate) fn clear(&mut self) {
        self.speaker.clear();
        self.text.clear();
        self.voice.clear();
        self.summary = None;
    }

    /// Install an independently attributed utterance. Returns its byte offset
    /// in the visible page, after the separator (if any).
    pub(crate) fn publish(&mut self, utterance: Self, new_line: bool) -> usize {
        if new_line && !self.text.is_empty() {
            self.text.reserve(1 + utterance.text.len());
            self.text.push('\n');
            let start = self.text.len();
            self.text.push_str(&utterance.text);
            self.speaker = utterance.speaker;
            self.voice = utterance.voice;
            self.summary = utterance.summary;
            start
        } else {
            *self = utterance;
            0
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryRecord {
    pub id: u64,
    pub checkpoint: Option<std::sync::Arc<SaveGameData>>,
    pub text: Vec<hiraku_text::template::LocalizableText>,
    /// The translatable speaker, when it was marked text. Last, so older
    /// saves without it still decode.
    #[serde(default)]
    pub speaker: Option<hiraku_text::template::LocalizableText>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TextEffectSnapshot {
    pub mode: String,
    pub cps: f32,
    pub fade_seconds: f32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CameraSnapshot {
    pub views: crate::render::camera::CameraState,
    pub timelines: crate::render::camera::CameraTweenState,
    #[serde(default, deserialize_with = "crate::render::camera::CameraShake::deserialize_track")]
    pub(crate) shake: Option<crate::render::camera::CameraShake>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadingPage {
    pub previously_read: bool,
    #[serde(default)]
    pub voiced: bool,
}

/// Actor-space motion and group opacity share a checkpoint sample, not a
/// deadline. Restarting either curve from the sampled value changes its path.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct ActorPoseSnapshot {
    pub position: [f32; 2],
    pub scale: f32,
    pub rotation: [f32; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct ActorPlacementSegment {
    pub from: ActorPoseSnapshot,
    pub to: ActorPoseSnapshot,
    pub elapsed: std::time::Duration,
    pub duration: std::time::Duration,
    pub animation: Option<crate::script::animation::AnimationSpec>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct ActorPlacementSnapshot {
    pub current: ActorPoseSnapshot,
    pub trajectory: Option<ActorPlacementSegment>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct ActorExitSnapshot {
    pub from_alpha: f32,
    pub duration: std::time::Duration,
    pub elapsed: std::time::Duration,
    pub easing: crate::script::animation::Easing,
    pub placement: ActorPlacementSnapshot,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename = "SceneSnapshot")]
pub struct SceneSnapshotData {
    /// Authored alternatives, in the project's language order.
    #[serde(default)]
    pub scene_titles: Arc<[String]>,
    #[serde(default)]
    pub voice_paused: bool,
    #[serde(default)]
    pub movies: Vec<MovieSnapshot>,
    pub input_mode: InputMode,
    pub printer_visible: bool,
    #[serde(default)]
    pub reading: Option<ReadingPage>,
    /// Saved page identity; an old slot must observe read progress made after saving.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reading_identity: Option<(String, u32)>,
    /// Latched (skip, auto) selections suspended for an unanswered story choice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choice_playback: Option<(bool, bool)>,
    #[serde(default)]
    pub post_process: crate::effect::post_process::PostProcessSettings,
    #[serde(default)]
    pub layer_shaders: crate::effect::catalog::LayerShaderSettings,
    #[serde(default)]
    pub spatial_stage: Option<crate::stage::runtime::StageSnapshot>,
    pub actor_depths: BTreeMap<String, f32>,
    pub clips: ClipState,
    pub actor_motions: BTreeMap<String, crate::script::actor_motion::ActorMotion>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub actor_clip_motions: BTreeMap<String, crate::script::actor_motion::ActorClipMotionState>,
    #[serde(default)]
    pub actor_blurs: BTreeMap<String, crate::script::actor_blur::ActorBlur>,
    #[serde(default)]
    pub actor_tints: BTreeMap<String, crate::script::actor_tint::ActorTint>,
    #[serde(default)]
    pub actor_color_grades: BTreeMap<String, crate::script::actor_color_grade::ActorColorGrade>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) actor_exits: BTreeMap<String, ActorExitSnapshot>,
    /// Outgoing expression parts are transient and cannot be reconstructed
    /// from the committed part set. Never persist a compound frame without them.
    #[serde(skip)]
    pub(crate) exit_crossfade_pending: bool,
    #[serde(default)]
    pub curtain: Option<CurtainSnapshot>,
    #[serde(default)]
    pub pictures: BTreeMap<String, PictureState>,
    pub background: Option<ImageLayerSnapshot>,
    #[serde(default)]
    pub sprites: Vec<SpriteSnapshot>,
    #[serde(default)]
    pub character_positions: BTreeMap<String, [f32; 2]>,
    pub character_rotations: BTreeMap<String, f32>,
    pub character_catalog_names: BTreeMap<String, String>,
    pub overlay_alpha: f32,
    pub bgm: Option<AudioSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) bgm_gain: Option<AudioGainRamp>,
    #[serde(default)]
    pub music_channels: BTreeMap<String, AudioSnapshot>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty", deserialize_with = "crate::scene::story_loops::deserialize")]
    pub(crate) story_loops: BTreeMap<String, crate::scene::story_loops::LoopSnapshot>,
    pub dialogue: Option<DialogueSnapshot>,
    /// Number of logged utterances concatenated in `dialogue.text` (0 when cleared, unlogged, or legacy).
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub(crate) dialogue_page_lines: u32,
    #[serde(default)]
    pub text_effect: TextEffectSnapshot,
    #[serde(default)]
    pub camera: CameraSnapshot,
}

fn is_zero_u32(value: &u32) -> bool {
    *value == 0
}

/// An immutable checkpoint revision, detached on the first subsequent scene write.
/// Serialization deliberately retains the original scene payload, not the backing.
#[derive(Clone, Debug, Default)]
pub struct SceneSnapshot(Arc<SceneSnapshotData>);

impl From<SceneSnapshotData> for SceneSnapshot {
    fn from(data: SceneSnapshotData) -> Self {
        Self(Arc::new(data))
    }
}

impl SceneSnapshot {
    pub fn into_data(self) -> SceneSnapshotData {
        Arc::unwrap_or_clone(self.0)
    }
}

impl Deref for SceneSnapshot {
    type Target = SceneSnapshotData;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for SceneSnapshot {
    fn deref_mut(&mut self) -> &mut Self::Target {
        Arc::make_mut(&mut self.0)
    }
}

impl Serialize for SceneSnapshot {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.as_ref().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for SceneSnapshot {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        SceneSnapshotData::deserialize(deserializer).map(Self::from)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CurtainSnapshot {
    pub color: [u8; 3],
    pub target_color: [u8; 3],
    pub mask: Option<String>,
    pub softness: f32,
    pub target: f32,
    pub remaining: std::time::Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum SeekKind {
    Scene,
    Choice,
}

/// Identifies a prefix of the slot's navigation trail, never a process-local request ID.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub(crate) struct SeekCursor {
    pub count: usize,
    pub scene: bool,
    pub choice: bool,
    pub armed: bool,
    pub history_end: u64,
    #[serde(default)]
    pub origin: bool,
    #[serde(default)]
    pub origin_armed: bool,
    #[serde(default)]
    pub point_id: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SaveGameData {
    #[serde(default)]
    pub(crate) seek_cursor: SeekCursor,
    /// Flat checkpoints: neither a point nor a dialogue history record embeds a trail.
    #[serde(default)]
    pub(crate) seek_points: Vec<Arc<SaveGameData>>,
    #[serde(default)]
    pub history_records: Vec<HistoryRecord>,
    #[serde(default)]
    pub dialogue_history: Vec<DialogueSnapshot>,
    #[serde(default)]
    pub replay: Option<crate::script::replay::ReplayJournal>,
    #[serde(default)]
    pub thumbnail_png: Vec<u8>,
    #[serde(default = "default_save_version")]
    pub version: u32,
    pub resume_script: String,
    #[serde(default)]
    pub random_seed: u64,
    #[serde(default)]
    pub rng_state: Option<RngState>,
    #[serde(default)]
    pub time_seed: i64,
    #[serde(default)]
    pub checkpoint: Option<SaveCheckpoint>,
    #[serde(default)]
    pub input_log: Vec<SavedInput>,
    #[serde(default)]
    pub scene: SceneSnapshot,
    #[serde(default)]
    pub vm_snapshot: Option<StoryRuntimeSnapshot>,
    #[serde(default)]
    pub pending_ui_screen: Option<String>,
    #[serde(default)]
    pub pending_ui_arguments: Vec<crate::script::ui::UiPayload>,
    /// Runtime UI roles selected by scripts (for example `dialogue` or `title`).
    /// This is state, not part of the bytecode/native ABI manifest.
    #[serde(default)]
    pub ui_registry: BTreeMap<String, String>,
    #[serde(default)]
    pub mounted_ui_overlays: BTreeMap<String, MountedUiOverlay>,
    #[serde(skip)]
    pub(crate) entry_baseline: Option<Arc<crate::script::entry_baseline::ScriptEntryBaseline>>,
}

fn default_save_version() -> u32 {
    CURRENT_SAVE_VERSION
}

impl SaveGameData {
    /// Clones presentation and metadata fields without duplicating heavy
    /// execution tables (`vm_snapshot` and `replay`) that are interned separately.
    pub(crate) fn clone_without_execution_tables(&self) -> Self {
        Self {
            seek_cursor: self.seek_cursor,
            seek_points: self.seek_points.clone(),
            history_records: self.history_records.clone(),
            dialogue_history: self.dialogue_history.clone(),
            replay: None,
            thumbnail_png: self.thumbnail_png.clone(),
            version: self.version,
            resume_script: self.resume_script.clone(),
            random_seed: self.random_seed,
            rng_state: self.rng_state.clone(),
            time_seed: self.time_seed,
            checkpoint: self.checkpoint.clone(),
            input_log: self.input_log.clone(),
            scene: self.scene.clone(),
            vm_snapshot: None,
            pending_ui_screen: self.pending_ui_screen.clone(),
            pending_ui_arguments: self.pending_ui_arguments.clone(),
            ui_registry: self.ui_registry.clone(),
            mounted_ui_overlays: self.mounted_ui_overlays.clone(),
            entry_baseline: None,
        }
    }
}

impl Default for SaveGameData {
    fn default() -> Self {
        Self {
            seek_cursor: SeekCursor::default(),
            seek_points: Vec::new(),
            history_records: Vec::new(),
            dialogue_history: Vec::new(),
            thumbnail_png: Vec::new(),
            version: CURRENT_SAVE_VERSION,
            replay: None,
            resume_script: String::new(),
            random_seed: 0,
            rng_state: None,
            time_seed: 0,
            checkpoint: None,
            input_log: Vec::new(),
            scene: SceneSnapshot::default(),
            vm_snapshot: None,
            pending_ui_screen: None,
            pending_ui_arguments: Vec::new(),
            ui_registry: BTreeMap::new(),
            mounted_ui_overlays: BTreeMap::new(),
            entry_baseline: None,
        }
    }
}

#[derive(Resource, Clone, Default)]
pub(crate) struct SceneSharedState(pub SceneSnapshot);
