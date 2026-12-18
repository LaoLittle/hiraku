use std::collections::BTreeSet;
use std::time::Duration;

use crate::{
    audio::{AudioCatalog, load_audio_catalog},
    movie::{MovieCatalog, load_movie_catalog},
    render::camera::CameraShake,
    scene::{
        DialogueHistoryState, DialogueTextEffect,
        clipping::ClipCommand,
        pictures::{PictureCommand, apply_picture_command_with_clips},
        story_loops::LoopSnapshot,
    },
    script::{
        animation::AnimationSpec,
        capabilities::StoryEffect,
        entry_baseline::ScriptEntryBaseline,
    },
    state::{AudioSnapshot, ReadingPage, SceneSnapshot},
    texture::{TextureCatalog, load_texture_catalog, resolve_dissolve_mask},
    vfs::VfsResource,
};

/// Lazy-loaded asset catalogs used while reducing logical presentation during
/// replay recovery. Catalogs are loaded on demand so minimal fixtures without
/// asset directories do not incur unnecessary VFS reads.
pub(crate) struct RecoveryAssets<'a> {
    vfs: &'a VfsResource,
    textures: Option<TextureCatalog>,
    audio: Option<AudioCatalog>,
    movies: Option<MovieCatalog>,
    clear_on_advance: bool,
}

impl<'a> RecoveryAssets<'a> {
    pub(crate) fn new(vfs: &'a VfsResource) -> Self {
        let clear_on_advance = vfs
            .0
            .printer_settings()
            .ok()
            .is_some_and(|settings| settings.clear_on_advance);
        Self {
            vfs,
            textures: None,
            audio: None,
            movies: None,
            clear_on_advance,
        }
    }

    pub(crate) fn vfs(&self) -> &'a VfsResource {
        self.vfs
    }

    pub(crate) fn clear_on_advance(&self) -> bool {
        self.clear_on_advance
    }

    pub(crate) fn textures(&mut self) -> Result<&TextureCatalog, String> {
        if self.textures.is_none() {
            self.textures = Some(load_texture_catalog(&self.vfs.0).map_err(|e| e.to_string())?);
        }
        Ok(self.textures.as_ref().expect("loaded texture catalog"))
    }

    pub(crate) fn audio(&mut self) -> Result<&AudioCatalog, String> {
        if self.audio.is_none() {
            self.audio = Some(load_audio_catalog(&self.vfs.0).map_err(|e| e.to_string())?);
        }
        Ok(self.audio.as_ref().expect("loaded audio catalog"))
    }

    pub(crate) fn movies(&mut self) -> Result<&MovieCatalog, String> {
        if self.movies.is_none() {
            self.movies = Some(load_movie_catalog(&self.vfs.0).map_err(|e| e.to_string())?);
        }
        Ok(self.movies.as_ref().expect("loaded movie catalog"))
    }
}

/// Authoritative recovered presentation produced by replay recovery.
///
/// Every recovered mutation has exactly one owner: it is either folded into
/// `scene` (installed once via `restore_scene_snapshot`) or queued in `effects`
/// (dispatched once through the normal ECS effect boundary). Never both.
#[derive(Clone, Debug, Default)]
pub(crate) struct RecoveredPresentation {
    pub(crate) scene: SceneSnapshot,
    pub(crate) effects: Vec<StoryEffect>,
}

/// Baseline-seeded presentation reducer used by both local and full replay.
pub(crate) struct Presentation {
    pub(crate) scene: SceneSnapshot,
    pub(crate) effects: Vec<StoryEffect>,
    keep_on_advance: bool,
    /// Movies started during this replay that have not been stopped. Their
    /// frame timing cannot be reconstructed without video decoding, so a
    /// candidate terminating with any active unreconstructable movie is rejected.
    unreconstructable_movies: BTreeSet<u64>,
}

impl Default for Presentation {
    fn default() -> Self {
        Self::empty()
    }
}

impl Presentation {
    pub(crate) fn empty() -> Self {
        Self {
            scene: SceneSnapshot::default(),
            effects: Vec::new(),
            keep_on_advance: false,
            unreconstructable_movies: BTreeSet::new(),
        }
    }

    pub(crate) fn from_baseline(baseline: &ScriptEntryBaseline) -> Self {
        let mut scene = baseline.scene.clone();
        // Transient exit/playback fields from the entry capture are never
        // carried forward into a reconstructed future.
        scene.choice_playback = None;
        scene.exit_crossfade_pending = false;
        Self {
            scene,
            effects: Vec::new(),
            keep_on_advance: false,
            unreconstructable_movies: BTreeSet::new(),
        }
    }

    pub(crate) fn reset(&mut self) {
        *self = Self::empty();
    }

    pub(crate) fn has_unreconstructable_movies(&self) -> bool {
        !self.unreconstructable_movies.is_empty()
    }

    pub(crate) fn story_loops_mut(&mut self) -> &mut std::collections::BTreeMap<String, LoopSnapshot> {
        &mut self.scene.story_loops
    }

    pub(crate) fn clear_named_music(&mut self, channel: &str) {
        self.scene.music_channels.remove(channel);
    }

    pub(crate) fn set_named_music_volume(&mut self, channel: &str, volume: f32) {
        if let Some(music) = self.scene.music_channels.get_mut(channel) {
            music.volume = volume;
        }
    }

    pub(crate) fn record_movie_started(&mut self, operation: u64) {
        self.unreconstructable_movies.insert(operation);
    }

    pub(crate) fn record_movie_stopped(&mut self, target: Option<u64>) {
        match target {
            Some(operation) => {
                self.scene
                    .movies
                    .retain(|movie| movie.movie_operation != Some(operation));
                self.unreconstructable_movies.remove(&operation);
            }
            None => {
                self.scene.movies.clear();
                self.unreconstructable_movies.clear();
            }
        }
    }

    /// Replicates the logical page-clearing half of `finish_dialogue_advance`
    /// without writing persistent profile reading progress.
    pub(crate) fn advance_dialogue(
        &mut self,
        clear_on_advance: bool,
        story: &mut crate::script::story::StoryRuntime,
    ) {
        let kept = std::mem::take(&mut self.keep_on_advance);
        if clear_on_advance && !kept {
            DialogueHistoryState::clear_dialogue_page(&mut self.scene);
            story.clear_dialogue_buffer();
        }
    }

    /// Disables latched playback automation on soft-release so the player
    /// observes the recovered boundary instead of auto-skipping past it.
    pub(crate) fn disable_playback_automation(&mut self) {
        self.scene.input_mode.fast_forward = false;
        self.scene.input_mode.auto = false;
        self.scene.input_mode.clamp_playback();
        self.scene.choice_playback = None;
    }

    pub(crate) fn record(
        &mut self,
        mut effect: StoryEffect,
        origin: &str,
        assets: &mut RecoveryAssets<'_>,
        history: &mut super::history::RecoveryHistory,
    ) -> Result<(), String> {
        use crate::stage::StageRuntimeCommand as Spatial;
        use StoryEffect::*;

        let instant = AnimationSpec::Linear(0.0, false);
        let new_line = matches!(effect, Say { new_line: true, .. });
        match &mut effect {
            Say {
                speaker,
                text,
                voice,
                voice_suppressed,
                summary,
                reading_site,
                keep_on_advance,
                ..
            } => {
                self.keep_on_advance = *keep_on_advance;
                self.scene.printer_visible = true;
                let voiced = !voice.is_empty() && !*voice_suppressed;
                self.update_reading_metadata(reading_site.as_ref(), voiced);
                history.publish_utterance(
                    &mut self.scene,
                    speaker,
                    text,
                    std::mem::take(voice),
                    summary.take(),
                    new_line,
                );
                return Ok(());
            }
            PresentDialogue {
                speaker,
                text,
                voice,
                voice_suppressed,
                summary,
                ..
            } => {
                self.keep_on_advance = false;
                self.scene.printer_visible = true;
                let voiced = !voice.is_empty() && !*voice_suppressed;
                self.update_reading_metadata(None, voiced);
                history.publish_utterance(
                    &mut self.scene,
                    speaker,
                    text,
                    std::mem::take(voice),
                    summary.take(),
                    false,
                );
                return Ok(());
            }
            ContinueDialogue {
                text,
                reading_site,
                keep_on_advance,
            } => {
                self.keep_on_advance = *keep_on_advance;
                self.scene.printer_visible = true;
                if let Some((section, index)) = reading_site.as_ref() {
                    let previously_read =
                        crate::storage::profile::reading_progress(section, *index, false)
                            .unwrap_or(false);
                    let voiced = self.scene.reading.is_some_and(|p| p.voiced);
                    self.scene.reading = Some(ReadingPage {
                        previously_read,
                        voiced,
                    });
                    self.scene.reading_identity = Some((section.clone(), *index));
                }
                history.continue_utterance(&mut self.scene, text);
                return Ok(());
            }
            ShowPrinter => {
                self.scene.printer_visible = true;
                return Ok(());
            }
            HidePrinter { clear, .. } => {
                self.scene.printer_visible = false;
                if *clear {
                    DialogueHistoryState::clear_dialogue_page(&mut self.scene);
                }
                return Ok(());
            }
            ClearDialogueText => {
                self.keep_on_advance = false;
                DialogueHistoryState::clear_dialogue_page(&mut self.scene);
                return Ok(());
            }
            DialogueSpeed(multiplier) => {
                let default_cps = DialogueTextEffect::default().cps;
                self.scene.text_effect.cps = default_cps * *multiplier;
                return Ok(());
            }
            InputMode(mode) => {
                let mut mode = mode.clone();
                mode.clamp_playback();
                self.scene.input_mode = mode;
                return Ok(());
            }
            SceneTitles(titles) => {
                self.scene.scene_titles = std::mem::take(titles).into();
                return Ok(());
            }
            MarkScene { origin } => {
                history.mark_scene(*origin);
                return Ok(());
            }
            VoicePaused(paused) => {
                self.scene.voice_paused = *paused;
                return Ok(());
            }
            SetActorDepth { id, depth } => {
                self.scene.actor_depths.insert(std::mem::take(id), *depth);
                return Ok(());
            }
            PostProcess { scope, parameters } => {
                *self.scene.post_process.layer_mut(*scope) = parameters.clone();
                return Ok(());
            }
            LayerShader { scope, effect } => {
                *self.scene.layer_shaders.layer_mut(*scope) = effect.clone();
                return Ok(());
            }
            ActorBlur {
                actor_id, radius, ..
            } => {
                let mut blur =
                    crate::script::actor_blur::ActorBlur::new(*radius, *radius, instant, None);
                blur.advance(0.0);
                self.scene.actor_blurs.insert(actor_id.clone(), blur);
                return Ok(());
            }
            ActorTint {
                actor_id, color, ..
            } => {
                let mut tint =
                    crate::script::actor_tint::ActorTint::new(*color, *color, instant, None);
                tint.advance(0.0);
                self.scene.actor_tints.insert(actor_id.clone(), tint);
                return Ok(());
            }
            ActorColorGrade {
                actor_id, grade, ..
            } => {
                let mut color_grade = crate::script::actor_color_grade::ActorColorGrade::new(
                    *grade, *grade, instant, None,
                );
                color_grade.advance(0.0);
                self.scene
                    .actor_color_grades
                    .insert(actor_id.clone(), color_grade);
                return Ok(());
            }
            PlayBgm {
                channel,
                path,
                volume,
                looped,
                ..
            } => {
                let audio = assets.audio()?;
                if let Some(definition) = audio.resolve_music(path) {
                    let snapshot = AudioSnapshot {
                        path: definition.path.clone(),
                        volume: *volume,
                        looped: *looped,
                    };
                    if let Some(name) = channel {
                        self.scene.music_channels.insert(name.clone(), snapshot);
                    } else {
                        self.scene.bgm = Some(snapshot);
                        self.scene.bgm_gain = None;
                    }
                }
                return Ok(());
            }
            StopBgm { .. } => {
                self.scene.bgm = None;
                self.scene.bgm_gain = None;
                return Ok(());
            }
            SetBgmVolume { volume, .. } => {
                self.scene.bgm_gain = None;
                if let Some(bgm) = self.scene.bgm.as_mut() {
                    bgm.volume = *volume;
                }
                return Ok(());
            }
            StopSfxChannel { channel, .. } => {
                self.scene.music_channels.remove(channel);
                return Ok(());
            }
            SetSfxChannelVolume {
                channel, volume, ..
            } => {
                if let Some(music) = self.scene.music_channels.get_mut(channel) {
                    music.volume = *volume;
                }
                return Ok(());
            }
            MovieBackground { operation, .. } => {
                self.record_movie_started(*operation);
                return Ok(());
            }
            StopMovie { target, .. } => {
                self.record_movie_stopped(*target);
                return Ok(());
            }
            SetPersistentCameraShake(spec) => {
                self.scene.camera.shake = Some(spec.map_or(CameraShake::Stopped, |spec| {
                    CameraShake::Persistent {
                        spec,
                        seed: 0,
                        step: 0,
                        phase: Duration::ZERO,
                    }
                }));
                return Ok(());
            }
            ShakeCamera { .. } => {
                // Finite motion is transient, but it still replaced any previous shake.
                self.scene.camera.shake = Some(CameraShake::Stopped);
                return Ok(());
            }
            Clip(_) => {
                let Clip(mut clip) = effect else { unreachable!() };
                if let ClipCommand::Picture {
                    id,
                    region: Some(_),
                } = &clip
                    && self
                        .scene
                        .pictures
                        .get(id)
                        .is_some_and(|picture| picture.video.is_some())
                {
                    return Err("video picture clipping is not implemented".into());
                }
                if let ClipCommand::Define { region, .. } = &mut clip
                    && let Some(name) = &region.mask
                {
                    let textures = assets.textures()?;
                    if let Some(texture) = textures.resolve(name) {
                        if texture.rect.is_some() {
                            return Err(format!(
                                "clip mask `{name}` must reference a whole image, not an atlas region"
                            ));
                        }
                        region.mask = Some(texture.path.clone());
                    } else if !textures.is_empty() {
                        return Err(format!("clip mask texture `{name}` is not defined"));
                    }
                }
                self.scene.clips.apply(clip)?;
                return Ok(());
            }
            Picture(_) => {
                let Picture(mut command) = effect else {
                    unreachable!()
                };
                match &mut command {
                    PictureCommand::Show { seconds, .. }
                    | PictureCommand::Transform { seconds, .. }
                    | PictureCommand::Hide { seconds, .. }
                    | PictureCommand::Exit { seconds, .. }
                    | PictureCommand::Tint { seconds, .. }
                    | PictureCommand::Blur { seconds, .. }
                    | PictureCommand::Oscillate { seconds, .. } => *seconds = 0.0,
                    PictureCommand::AnimateX { step_seconds, .. } => *step_seconds = 0.0,
                    PictureCommand::Pivot { .. }
                    | PictureCommand::PostProcess { .. }
                    | PictureCommand::Blend { .. }
                    | PictureCommand::Shader { .. }
                    | PictureCommand::StartJitter { .. }
                    | PictureCommand::Noise { .. }
                    | PictureCommand::Clear
                    | PictureCommand::StopMotion { .. } => (),
                }
                // Resolve logical texture/movie/dissolve names ONLY for new
                // replay commands; baseline pictures already hold resolved paths.
                if let PictureCommand::Show {
                    id,
                    path,
                    rect,
                    dissolve,
                    video,
                    ..
                } = &mut command
                {
                    if let Some(video) = video.as_mut() {
                        if self.scene.clips.picture_region(id).is_some() {
                            return Err(
                                "remove the picture clip before showing a video; video clipping is not implemented"
                                    .into(),
                            );
                        }
                        let movies = assets.movies()?;
                        if let Some(definition) = movies.resolve(path) {
                            *path = definition.path.clone();
                            video.layout = definition.layout;
                        } else if !movies.is_empty() {
                            return Err(format!("movie `{path}` is not defined"));
                        }
                    } else {
                        let textures = assets.textures()?;
                        if let Some(texture) = textures.resolve(path) {
                            *path = texture.path.clone();
                            *rect = texture.rect;
                        } else if !textures.is_empty() {
                            return Err(format!("texture `{path}` is not defined"));
                        }
                        if let Some(dissolve) = dissolve.as_mut() {
                            if !textures.is_empty() || textures.resolve(&dissolve.path).is_some() {
                                resolve_dissolve_mask(Some(textures), &mut dissolve.path)?;
                            }
                        }
                    }
                }
                let crate::state::SceneSnapshotData {
                    pictures, clips, ..
                } = &mut *self.scene;
                apply_picture_command_with_clips(pictures, clips, command)?;
                return Ok(());
            }
            WaitPictureReady(id) => {
                return if self.scene.pictures.contains_key(id) {
                    Ok(())
                } else {
                    Err(format!("picture `{id}` does not exist"))
                };
            }
            Spatial(_) => {
                let Spatial(mut command) = effect else {
                    unreachable!()
                };
                match &mut command {
                    Spatial::Open { path: target, .. } => {
                        *target = assets.vfs().0.resolve_path(Some(origin), target);
                    }
                    Spatial::Camera { animation, .. }
                    | Spatial::View { animation, .. }
                    | Spatial::Shake { animation, .. } => *animation = instant,
                    Spatial::Play { looping: false, .. } => return Ok(()),
                    Spatial::Play { looping: true, .. }
                    | Spatial::Close { .. }
                    | Spatial::Place { .. }
                    | Spatial::Clip { .. }
                    | Spatial::LightColor { .. }
                    | Spatial::Effect { .. } => (),
                }
                crate::stage::runtime::StageSnapshot::apply(&mut self.scene.spatial_stage, command)?;
                return Ok(());
            }
            // Residual ECS effects: keep in order with zero-duration playback.
            ShowCharacter {
                placement_animation,
                ..
            } => *placement_animation = Some(instant),
            HideCharacter {
                actor_id, duration, ..
            } => {
                *duration = Duration::ZERO;
                let target = actor_id.clone();
                match target.as_deref() {
                    Some(id) => {
                        self.scene.actor_clip_motions.remove(id);
                        self.scene.actor_motions.remove(id);
                    }
                    None => {
                        self.scene.actor_clip_motions.clear();
                        self.scene.actor_motions.clear();
                    }
                }
                self.effects.retain(|e| {
                    !matches!(
                        e,
                        ActorClipMotion { actor_id: old, .. }
                            if target.as_deref().is_none_or(|id| id == old)
                    )
                });
            }
            ActorMotion { transition, .. } => {
                transition.animation = instant;
                transition.oscillation = None;
            }
            ActorClipMotion {
                actor_id,
                kind,
                duration,
                ..
            } => {
                use crate::script::actor_motion::ActorClipMotionKind;
                match kind {
                    ActorClipMotionKind::Loop => {
                        *duration = Some(Duration::ZERO);
                        let target = actor_id.clone();
                        self.scene.actor_clip_motions.remove(&target);
                        self.effects.retain(|e| {
                            !matches!(e, ActorClipMotion { actor_id: old, .. } if old == &target)
                        });
                    }
                    ActorClipMotionKind::OneShot => return Ok(()),
                    ActorClipMotionKind::Clear => {
                        let target = actor_id.clone();
                        self.scene.actor_clip_motions.remove(&target);
                        self.effects.retain(|e| {
                            !matches!(e, ActorClipMotion { actor_id: old, .. } if old == &target)
                        });
                        return Ok(());
                    }
                }
            }
            StopActorMotion { actor_id } => {
                let target = actor_id.clone();
                self.scene.actor_clip_motions.remove(&target);
                if let Some(motion) = self.scene.actor_motions.get_mut(&target) {
                    motion.stop();
                }
                self.effects.retain(|e| {
                    !matches!(e, ActorClipMotion { actor_id: old, .. } if old == &target)
                });
            }
            StartActorJitter { .. } => (),
            SetBackground { fade_in, .. } => *fade_in = None,
            SetCurtain { duration, .. } => *duration = None,
            SetCamera { duration, .. } => *duration = Duration::ZERO,
            // Transient audio, persistence, notifications, and control effects
            // are suppressed during replay recovery.
            Composition(_)
            | Log(_)
            | SaveSlot(_)
            | LoadSlot(_)
            | DeleteSlot(_)
            | StopVoice
            | PlayGuide(_)
            | PlaySfxChannel { .. }
            | PlayVoice { .. }
            | PlaySfx { .. }
            | Exit
            | Delay { .. }
            | WaitForReveal { .. }
            | Navigate(_)
            | SetUiRole { .. }
            | MountUiOverlay { .. }
            | UnmountUiOverlay { .. }
            | AdjustSetting { .. }
            | SetPreference(_) => return Ok(()),
        }
        self.effects.push(effect);
        Ok(())
    }

    fn update_reading_metadata(&mut self, reading_site: Option<&(String, u32)>, voiced: bool) {
        if let Some((section, index)) = reading_site {
            let previously_read =
                crate::storage::profile::reading_progress(section, *index, false).unwrap_or(false);
            self.scene.reading = Some(ReadingPage {
                previously_read,
                voiced,
            });
            self.scene.reading_identity = Some((section.clone(), *index));
        } else {
            self.scene.reading = Some(ReadingPage {
                previously_read: false,
                voiced,
            });
            self.scene.reading_identity = None;
        }
    }

    pub(crate) fn finish(self) -> RecoveredPresentation {
        RecoveredPresentation {
            scene: self.scene,
            effects: self.effects,
        }
    }
}
