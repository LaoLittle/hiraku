use crate::scene::command_runtime::PendingScriptCommands;
use crate::scene::command_runtime::{
    AlphaMaskMaterial, AnimationState, AppExit, CameraShakeState, CameraState, CameraTweenState,
    CharacterCatalog, ChoiceUi, DialogueHistoryState, DialogueRoot, DialogueState, FrontendState,
    HintText, LineText, MultiplyMaterial, OverlayUiState, PendingAnimationCancels,
    PendingCharacterShows, PendingMovieWaits, PendingWaits, SceneChoiceState, SceneSharedState,
    ScreenUiState, ScriptRuntimeState, SpeakerText, StageState, SystemParam, TextureCatalog,
    UiFonts, UiStyle, UserSettings, VfsResource, VideoPlayer, VoiceState, WorldSpriteMaterial,
};
use bevy::prelude::*;

#[derive(SystemParam)]
pub(crate) struct UiCommandContext<'w, 's> {
    pub(crate) ui_fonts: Res<'w, UiFonts>,
    pub(crate) ui_style: Res<'w, UiStyle>,
    pub(crate) dialogue_state: ResMut<'w, DialogueState>,
    pub(crate) pacing: Option<ResMut<'w, crate::scene::playback::FastForward>>,
    pub(crate) dialogue_history: ResMut<'w, DialogueHistoryState>,
    pub(crate) choice_state: ResMut<'w, SceneChoiceState>,
    pub(crate) screen_state: ResMut<'w, ScreenUiState>,
    pub(crate) overlay_state: ResMut<'w, OverlayUiState>,
    pub(crate) choice_ui_roots: Query<'w, 's, Entity, (With<ChoiceUi>, Without<ChildOf>)>,
    pub(crate) dialogue_root:
        Query<'w, 's, &'static mut Visibility, (With<DialogueRoot>, Without<HintText>)>,
    pub(crate) speaker_text:
        Query<'w, 's, &'static mut Text, (With<SpeakerText>, Without<LineText>)>,
    pub(crate) line_text: Query<'w, 's, &'static mut Text, (With<LineText>, Without<SpeakerText>)>,
    pub(crate) line_text_entity: Query<'w, 's, Entity, (With<LineText>, Without<SpeakerText>)>,
}

#[derive(SystemParam)]
pub(crate) struct ScriptExecutionCommandContext<'w> {
    pub(crate) pending_commands: ResMut<'w, PendingScriptCommands>,
    pub(crate) runtime: ResMut<'w, ScriptRuntimeState>,
    pub(crate) animations: ResMut<'w, AnimationState>,
    pub(crate) animation_cancels: ResMut<'w, PendingAnimationCancels>,
    pub(crate) video_player: ResMut<'w, VideoPlayer>,
    pub(crate) movie_waits: ResMut<'w, PendingMovieWaits>,
    pub(crate) host_control: ResMut<'w, crate::runtime_control::RuntimeControlStatus>,
}

#[derive(SystemParam)]
pub(crate) struct RenderAssetCommandContext<'w> {
    pub(crate) movies: Option<Res<'w, crate::movie::MovieCatalog>>,
    pub(crate) textures: Option<Res<'w, TextureCatalog>>,
    pub(crate) canvas: crate::display::SceneCanvas<'w>,
    pub(crate) preview: ResMut<'w, crate::scene::save_preview::SavePreview>,
    pub(crate) preview_cache: Option<ResMut<'w, crate::scene::save_preview::SavePreviewCache>>,
    pub(crate) images: Res<'w, Assets<Image>>,
    pub(crate) uploaded_images: Option<Res<'w, crate::scene::screen_ui::deferred_image::UploadedImages>>,
    pub(crate) characters: Res<'w, CharacterCatalog>,
    pub(crate) meshes: ResMut<'w, Assets<Mesh>>,
    pub(crate) alpha_mask_materials: ResMut<'w, Assets<AlphaMaskMaterial>>,
    pub(crate) multiply_materials: ResMut<'w, Assets<MultiplyMaterial>>,
    pub(crate) world_sprite_materials: ResMut<'w, Assets<WorldSpriteMaterial>>,
}

#[derive(SystemParam)]
pub(crate) struct SceneCommandContext<'w, 's> {
    pub(crate) dependencies: ResMut<'w, crate::dependencies::ScriptDependencies>,
    pub(crate) commands: Commands<'w, 's>,
    pub(crate) app_exit: MessageWriter<'w, AppExit>,
    pub(crate) exit_policy: Res<'w, crate::runtime_control::RuntimeExitPolicy>,
    pub(crate) exit_requests: MessageWriter<'w, crate::runtime_control::RuntimeExitRequested>,
    pub(crate) asset_server: Res<'w, AssetServer>,
    pub(crate) render_assets: RenderAssetCommandContext<'w>,
    pub(crate) vfs: Res<'w, VfsResource>,
    pub(crate) shared_state: ResMut<'w, SceneSharedState>,
    pub(crate) user_settings: ResMut<'w, UserSettings>,
    pub(crate) ui: UiCommandContext<'w, 's>,
    pub(crate) frontend: ResMut<'w, FrontendState>,
    pub(crate) stage: ResMut<'w, StageState>,
    pub(crate) execution: ScriptExecutionCommandContext<'w>,
    pub(crate) camera_state: ResMut<'w, CameraState>,
    pub(crate) camera_tweens: ResMut<'w, CameraTweenState>,
    pub(crate) camera_shake: ResMut<'w, CameraShakeState>,
    pub(crate) voice_state: ResMut<'w, VoiceState>,
    pub(crate) pending_characters: ResMut<'w, PendingCharacterShows>,
    pub(crate) waits: ResMut<'w, PendingWaits>,
    pub(crate) save_captures:
        Query<'w, 's, (), With<crate::scene::save_preview::PendingSlotMutation>>,
    pub(crate) exit: Option<ResMut<'w, crate::runtime_control::ExitDrain>>,
    pub(crate) stage_provenance: Option<ResMut<'w, crate::stage_inspect::StageProvenanceTable>>,
    pub(crate) stage_overrides: Option<ResMut<'w, crate::stage_inspect::StageOverrideState>>,
}
