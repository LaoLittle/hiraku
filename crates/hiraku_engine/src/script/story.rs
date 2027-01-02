use super::{capabilities, replay, replay_restore, stored_value_to_hks, ui::UiPayload};
use crate::{
    state::{SaveGameData, SceneSharedState, StoredValue},
    storage::StorageError,
    texture::TextureCatalog,
    vfs::VfsResource,
};
use crate::scene::screen_ui::printer_visibility::DIALOGUE_OVERLAY;
use bevy::math::{Vec2, Vec3};
use std::{collections::BTreeMap, time::Duration};

pub(crate) use super::command::{
    AnimationCommand, AnimationId, AudioCommand, CameraCommand, CharacterCommand, CharacterEase,
    DialogueCommand, ResolvedCharacterKeyframe, RuntimeCommand, ScriptCommand, SettingsCommand,
    StageCommand, UiCommand, VideoCommand, VoicePlaybackMode,
};
pub(crate) use super::project::{
    StoryProgram, compile_library_project_with_pass_and_modules, compile_story_program,
};
#[cfg(test)]
pub(crate) use super::project::{UNIT_UI_FIXTURE, compile_story_fixture};
pub(crate) use super::runtime::{
    CameraEffectScope, CameraProjectionMode, RuntimeGeneration, ScriptRuntimeState,
};
pub(crate) use super::stdlib::{dialogue_source, profile_source, ui_types_source};
pub(crate) use super::story_runtime::{
    EffectInstanceId, ResponseDisposition, StoryEntrySnapshot, StoryRuntime, StoryRuntimeEvent,
};
#[allow(unused_imports)]
pub(crate) use super::replay_restore::{
    DivergenceReason, PreparedHistory, RecoveredPresentation, RecoveryMode, RecoveryOutcome,
    ReplayOrigin, SavedHistorySource,
};
pub use super::story_runtime::StoryRuntimeSnapshot;
pub(crate) fn compile_story_bytecode(
    path: &str,
    source: &str,
) -> Result<hiraku_script::Bytecode, String> {
    compile_story_bytecode_with_modules(
        path,
        source,
        &super::custom_modules::CustomNativeModules::default(),
    )
}

pub(crate) fn compile_story_bytecode_with_modules(
    path: &str,
    source: &str,
    modules: &super::custom_modules::CustomNativeModules,
) -> Result<hiraku_script::Bytecode, String> {
    if !path.ends_with(".hks") {
        return Err(format!(
            "executable scripts must use the `.hks` extension: `{path}`"
        ));
    }
    capabilities::compile_story_bytecode_with_options_and_modules(
        path,
        source,
        hiraku_script::RenderOptions::terminal(),
        modules,
    )
}
pub(crate) fn script_command_from_effect(
    effect: capabilities::StoryEffect,
    textures: Option<&TextureCatalog>,
) -> Result<ScriptCommand, String> {
    use capabilities::StoryEffect;

    Ok(match effect {
        StoryEffect::InputMode(mode) => ScriptCommand::Runtime(RuntimeCommand::InputMode(mode)),
        StoryEffect::MarkScene { origin } => ScriptCommand::Runtime(RuntimeCommand::MarkScene { origin }),
        StoryEffect::SceneTitles(titles) => ScriptCommand::Runtime(RuntimeCommand::SceneTitles(titles)),
        StoryEffect::ClearDialogueText => ScriptCommand::Dialogue(DialogueCommand::ClearText),
        StoryEffect::ShakeCamera {
            amplitude,
            interval,
            duration,
        } => ScriptCommand::Camera(CameraCommand::Shake {
            amplitude: Vec2::from_array(amplitude),
            interval,
            duration,
            animation_id: None,
            instance: None,
            reconnect: false,
        }),
        StoryEffect::SetPersistentCameraShake(spec) =>
            ScriptCommand::Camera(CameraCommand::SetPersistentShake(spec)),
        StoryEffect::Spatial(command) => ScriptCommand::Stage(StageCommand::Spatial(command)),
        StoryEffect::Log(message) => ScriptCommand::Runtime(RuntimeCommand::Log(message)),
        StoryEffect::DialogueSpeed(multiplier) => {
            ScriptCommand::Dialogue(DialogueCommand::Speed(multiplier))
        }
        StoryEffect::StopBgm { duration } => ScriptCommand::Audio(AudioCommand::StopBgm {
            fade: duration,
            animation_id: None,
        }),
        StoryEffect::SetBgmVolume { volume, duration } => ScriptCommand::Audio(AudioCommand::SetBgmVolume {
            volume, duration, owner: None, reconnect: false, animation_id: None,
        }),
        StoryEffect::StopVoice => ScriptCommand::Audio(AudioCommand::StopVoice),
        StoryEffect::VoicePaused(paused) => ScriptCommand::Audio(AudioCommand::VoicePaused(paused)),
        StoryEffect::Exit => ScriptCommand::Runtime(RuntimeCommand::Exit),
        StoryEffect::Navigate(navigation) => ScriptCommand::Runtime(RuntimeCommand::Navigate {
            request: navigation,
            program: None,
        }),
        StoryEffect::AdjustSetting { name, delta } => {
            ScriptCommand::Settings(SettingsCommand::Adjust { name, delta })
        }
        StoryEffect::SetPreference(change) => {
            ScriptCommand::Settings(SettingsCommand::Preference(change))
        }
        StoryEffect::StopMovie { duration, target } => ScriptCommand::Video(VideoCommand::Stop {
            duration,
            target,
            done: None,
            instance: None,
        }),
        StoryEffect::Say {
            speaker,
            text,
            voice,
            voice_suppressed,
            reading,
            new_line,
            summary,
            reading_site,
            keep_on_advance,
            ..
        } => {
            let voiced = !voice.is_empty() && !voice_suppressed;
            ScriptCommand::Dialogue(DialogueCommand::Say {
                summary,
                new_line,
                reading,
                speaker,
                text,
                voice,
                voiced,
                animation_id: None,
                reading_site,
                keep_on_advance,
            })
        }
        StoryEffect::PresentDialogue { speaker, text, voice, voice_suppressed, reading, summary, .. } => {
            let voiced = !voice.is_empty() && !voice_suppressed;
            ScriptCommand::Dialogue(DialogueCommand::Present { speaker, text, voice, voiced, reading, summary })
        }
        StoryEffect::ContinueDialogue { text, reading_site, keep_on_advance } => {
            ScriptCommand::Dialogue(DialogueCommand::Continue {
                text,
                animation_id: None,
                reading_site,
                keep_on_advance,
            })
        }
        StoryEffect::PostProcess { scope, parameters } => {
            ScriptCommand::Camera(CameraCommand::PostProcess { scope, parameters })
        }
        StoryEffect::LayerShader { scope, effect } => {
            ScriptCommand::Camera(CameraCommand::LayerShader { scope, effect })
        }
        StoryEffect::SetCamera {
            blur,
            zoom,
            zoom_view_space,
            offset,
            anchor,
            rotation,
            projection,
            scope,
            duration,
            ease,
        } => ScriptCommand::Camera(CameraCommand::Set {
            blur_intensity: blur,
            zoom,
            zoom_view_space,
            offset: offset.map(Vec3::from_array),
            anchor: anchor.map(Vec2::from_array),
            rotation: rotation.map(Vec3::from_array),
            projection,
            scope,
            duration,
            ease,
            animation_id: None,
        }),
        StoryEffect::Delay { .. } => {
            return Err("delay must be dispatched through the story wait boundary".into());
        }
        StoryEffect::Composition(mut transition) => {
            transition.resolve_mask(textures)?;
            ScriptCommand::Stage(StageCommand::Composition { transition, done: None })
        }
        StoryEffect::SetCurtain {
            color,
            opacity,
            duration,
            mask,
            softness,
        } => ScriptCommand::Stage(StageCommand::SetCurtain {
            color,
            opacity,
            fade: duration,
            softness,
            mask: mask
                .map(|mut name| crate::texture::resolve_dissolve_mask(textures, &mut name).map(|()| name))
                .transpose()?,
        }),
        StoryEffect::SetBackground { texture, fade_in } => {
            let definition = textures
                .and_then(|catalog| catalog.resolve(&texture))
                .ok_or_else(|| format!("texture `{texture}` is not defined"))?;
            ScriptCommand::Stage(StageCommand::SetBackground {
                path: definition.path.clone(),
                fade: fade_in,
                animation_id: None,
            })
        }
        StoryEffect::Clip(clip) => ScriptCommand::Stage(StageCommand::Clip(clip)),
        StoryEffect::SetActorDepth { id, depth } => {
            ScriptCommand::Stage(StageCommand::SetActorDepth { id, depth })
        }
        StoryEffect::Picture(mut picture) => {
            if let crate::scene::pictures::PictureCommand::Show {
                path,
                rect,
                dissolve,
                video: None,
                ..
            } = &mut picture
            {
                let texture = textures
                    .and_then(|catalog| catalog.resolve(path))
                    .ok_or_else(|| format!("texture `{path}` is not defined"))?;
                *path = texture.path.clone();
                *rect = texture.rect;
                if let Some(dissolve) = dissolve {
                    crate::texture::resolve_dissolve_mask(textures, &mut dissolve.path)?;
                }
            }
            ScriptCommand::Stage(StageCommand::Picture(picture))
        }
        StoryEffect::StartActorJitter { actor_id, spec } => {
            ScriptCommand::Character(CharacterCommand::StartJitter { actor_id, spec })
        }
        StoryEffect::StopActorMotion { actor_id } => {
            ScriptCommand::Character(CharacterCommand::StopMotion { actor_id })
        }
        StoryEffect::ActorMotion {
            actor_id,
            revision,
            transition,
        } => ScriptCommand::Character(CharacterCommand::Motion {
            actor_id,
            revision,
            transition,
            animation_id: None,
        }),
        StoryEffect::ActorClipMotion {
            actor_id,
            character_name,
            revision,
            motion,
            kind,
            duration,
            easing,
        } => ScriptCommand::Character(CharacterCommand::ClipMotion {
            actor_id,
            character_name,
            revision,
            motion,
            kind,
            duration,
            easing,
            animation_id: None,
        }),
        StoryEffect::SaveSlot(_) | StoryEffect::LoadSlot(_) | StoryEffect::DeleteSlot(_) => {
            return Err("storage mutations require their blocking operation boundary".into());
        }
        StoryEffect::HideCharacter { actor_id, duration, easing } => {
            ScriptCommand::Character(CharacterCommand::Hide { actor_id, duration, easing })
        }
        StoryEffect::ActorBlur {
            actor_id,
            radius,
            animation,
        } => ScriptCommand::Character(CharacterCommand::Blur {
            actor_id,
            radius,
            animation,
            animation_id: None,
        }),
        StoryEffect::ActorTint {
            actor_id,
            color,
            animation,
        } => ScriptCommand::Character(CharacterCommand::Tint {
            actor_id,
            color,
            animation,
            animation_id: None,
        }),
        StoryEffect::ActorColorGrade {
            actor_id,
            grade,
            animation,
        } => ScriptCommand::Character(CharacterCommand::ColorGrade {
            actor_id,
            grade,
            animation,
            animation_id: None,
        }),
        StoryEffect::ShowCharacter {
            rotation,
            placement_animation,
            actor_id,
            character_name,
            expressions,
            position,
            scale,
            focused,
            dissolve,
        } => ScriptCommand::Character(CharacterCommand::Show {
            rotation,
            placement_animation,
            actor_id,
            character_name,
            expressions,
            position: Vec2::new(position[0], position[1]),
            scale,
            focused,
            dissolve: dissolve
                .map(|(mut name, softness)| crate::texture::resolve_dissolve_mask(textures, &mut name).map(|()| (name, softness)))
                .transpose()?,
            fade: placement_animation
                .map(|animation| std::time::Duration::from_secs_f32(animation.duration())),
            animation_id: None,
            placement_animation_id: None,
        }),
        StoryEffect::StopSfxChannel { channel, duration } => {
            ScriptCommand::Audio(AudioCommand::StopSfxChannel {
                owner: None,
                reconnect: false,
                channel,
                animation_id: None,
                fade: duration,
            })
        }
        StoryEffect::SetSfxChannelVolume {
            channel,
            volume,
            seconds,
        } => ScriptCommand::Audio(AudioCommand::SetSfxChannelVolume {
            owner: None,
            reconnect: false,
            channel,
            volume,
            duration: Duration::from_secs_f64(seconds),
            animation_id: None,
        }),
        StoryEffect::SetUiRole { .. }
        | StoryEffect::MountUiOverlay { .. }
        | StoryEffect::UnmountUiOverlay { .. }
        | StoryEffect::HidePrinter { .. }
        | StoryEffect::WaitForReveal { .. }
        | StoryEffect::WaitPictureReady(_)
        | StoryEffect::ShowPrinter
        | StoryEffect::PlayBgm { .. }
        | StoryEffect::PlaySfx { .. }
        | StoryEffect::MovieBackground { .. }
        | StoryEffect::PlayGuide(_)
        | StoryEffect::PlaySfxChannel { .. }
        | StoryEffect::PlayVoice { .. } => {
            return Err("effect requires script runtime asset resolution".to_string());
        }
    })
}

#[derive(Debug, Clone)]
pub(crate) enum ScriptResponse {
    Continue,
    Choice(StoredValue),
    UiResult(UiPayload),
}

/// Transient token joining the active story boundary/effect to its ECS response.
/// Restored boundaries receive fresh tokens; the allocator survives session replacement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct ScriptRequestId(pub(crate) u64);

/// Transient response emitted by UI/input systems. Durable waiting state lives
/// in the script runtime; this message only reports that an external fact occurred.
#[derive(bevy::prelude::Message, Clone, Debug)]
pub(crate) struct ScriptResponseMessage {
    pub(crate) request: ScriptRequestId,
    pub(crate) response: ScriptResponse,
}

#[derive(Clone, Debug)]
pub(crate) struct ScriptBootstrap {
    pub(crate) replay: Option<replay::ReplayJournal>,
    pub(crate) requires_exit_checkpoint: bool,
    pub(crate) startup_script: String,
    pub(crate) values: BTreeMap<String, StoredValue>,
    pub(crate) snapshot: Option<StoryRuntimeSnapshot>,
    pub(crate) pending_ui_screen: Option<String>,
    pub(crate) pending_ui_arguments: Vec<UiPayload>,
    pub(crate) ui_registry: BTreeMap<String, String>,
    pub(crate) mounted_ui_overlays: BTreeMap<String, crate::state::MountedUiOverlay>,
    pub(crate) entry_baseline: Option<std::sync::Arc<super::entry_baseline::ScriptEntryBaseline>>,
}

impl ScriptBootstrap {
    #[cfg(test)]
    pub(crate) fn from_save(data: &SaveGameData) -> Result<Self, String> {
        Self::take_from_save(&mut data.clone())
    }

    pub(crate) fn take_from_save(data: &mut SaveGameData) -> Result<Self, String> {
        if data.version != crate::state::CURRENT_SAVE_VERSION {
            // History checkpoints bypass the storage decoder, but must obey
            // the same presentation/execution compatibility boundary.
            data.vm_snapshot = None;
            data.entry_baseline = None;
        }
        if data.vm_snapshot.is_none()
            && data
                .replay
                .as_ref()
                .is_none_or(|journal| journal.playback().is_err())
        {
            return Err("save has no restorable VM checkpoint; complete session replay is not available; the save was not loaded".into());
        }
        if let Some((section, index)) = &data.scene.reading_identity
            && let Some(page) = data.scene.reading {
            let read = crate::storage::profile::reading_progress(section, *index, false).map_err(|e| e.to_string())?;
            if read != page.previously_read {
                data.scene.reading = Some(crate::state::ReadingPage { previously_read: read, ..page });
            }
        }
        // Older checkpoints can contain the visible line but not its implicit
        // UI mount. The restored wait does not re-emit the line that opened it.
        if data.scene.printer_visible && data.scene.dialogue.is_some()
            && !data.mounted_ui_overlays.contains_key(DIALOGUE_OVERLAY)
            && let Some(component) = data.ui_registry.get("dialogue")
        {
            restore_dialogue_mount(&mut data.mounted_ui_overlays, component)?;
        }
        Ok(Self {
            startup_script: data.resume_script.clone(),
            requires_exit_checkpoint: !data.scene.actor_exits.is_empty(),
            replay: data.replay.take(),
            values: BTreeMap::new(),
            snapshot: data.vm_snapshot.take(),
            pending_ui_screen: data.pending_ui_screen.take(),
            pending_ui_arguments: std::mem::take(&mut data.pending_ui_arguments),
            ui_registry: std::mem::take(&mut data.ui_registry),
            mounted_ui_overlays: std::mem::take(&mut data.mounted_ui_overlays),
            entry_baseline: data.entry_baseline.take(),
        })
    }
}

pub(crate) fn restore_dialogue_mount(
    mounts: &mut BTreeMap<String, crate::state::MountedUiOverlay>,
    component: &str,
) -> Result<(), String> {
    if !mounts.get(DIALOGUE_OVERLAY).is_some_and(|mount| mount.component == component) {
        mounts.insert(DIALOGUE_OVERLAY.into(), crate::state::MountedUiOverlay {
            component: component.to_owned(),
            arguments: vec![UiPayload::plain(&hiraku_script::Value::Map(hiraku_script::IndexMap::new()))?],
        });
    }
    Ok(())
}

/// Coherent, validated replacement produced by exact restore or replay recovery
/// and committed atomically by `scene/runtime_menu.rs`.
pub(crate) struct PreparedLoad {
    pub(crate) runtime: ScriptRuntimeState,
    pub(crate) scene: crate::state::SceneSnapshot,
    pub(crate) history: PreparedHistory,
    pub(crate) presentation_effects: Vec<capabilities::StoryEffect>,
    pub(crate) outcome: RecoveryOutcome,
}

impl PreparedLoad {
    #[cfg(test)]
    pub(crate) fn from_exact_save(mut save: SaveGameData) -> Self {
        let history = PreparedHistory::from_exact_save(&mut save, None);
        Self {
            runtime: ScriptRuntimeState::default(),
            scene: save.scene,
            history,
            presentation_effects: Vec::new(),
            outcome: RecoveryOutcome::ExactCheckpoint,
        }
    }
}

pub(crate) fn prepare_story_load(
    vfs: &VfsResource,
    mut save: SaveGameData,
    user_settings: &crate::storage::UserSettings,
    program: Option<StoryProgram>,
    mode: RecoveryMode,
) -> Result<PreparedLoad, String> {
    let bootstrap = ScriptBootstrap::take_from_save(&mut save)?;
    let program = program.and_then(|p| p.for_path(&bootstrap.startup_script));
    let mut runtime = ScriptRuntimeState::default();
    let (outcome, prepared_history) = start_story_runtime_with_recovery(
        vfs,
        &mut runtime,
        bootstrap,
        user_settings,
        program,
        SavedHistorySource::from_save(&save),
        mode,
    )?;
    let history = prepared_history
        .unwrap_or_else(|| PreparedHistory::from_exact_save(&mut save, runtime.entry_baseline.as_deref()));
    let (mut scene, presentation_effects) = match runtime.recovered_presentation.take() {
        Some(recovered) => (recovered.scene, recovered.effects),
        None => (save.scene, Vec::new()),
    };
    if let Some(story) = runtime.story()
        && scene
            .story_loops
            .iter()
            .any(|(name, sound)| !story.owns_saved_loop(name, sound))
    {
        scene
            .story_loops
            .retain(|name, sound| story.owns_saved_loop(name, sound));
    }
    runtime.synchronize_input_mode(&scene.input_mode);
    Ok(PreparedLoad {
        runtime,
        scene,
        history,
        presentation_effects,
        outcome,
    })
}

#[cfg(test)]
pub(crate) fn start_story_runtime(
    vfs: &VfsResource,
    runtime: &mut ScriptRuntimeState,
    bootstrap: ScriptBootstrap,
    user_settings: &crate::storage::UserSettings,
) -> Result<(), String> {
    let program = runtime
        .retained_story()
        .and_then(|story| story.program_for_path(&bootstrap.startup_script));
    start_story_runtime_with_program(vfs, runtime, bootstrap, user_settings, program)
}

#[cfg(test)]
pub(crate) fn start_story_runtime_with_mode(
    vfs: &VfsResource,
    runtime: &mut ScriptRuntimeState,
    bootstrap: ScriptBootstrap,
    user_settings: &crate::storage::UserSettings,
    mode: RecoveryMode,
) -> Result<RecoveryOutcome, String> {
    let program = runtime
        .retained_story()
        .and_then(|story| story.program_for_path(&bootstrap.startup_script));
    let (outcome, _) = start_story_runtime_with_recovery(
        vfs,
        runtime,
        bootstrap,
        user_settings,
        program,
        SavedHistorySource::empty(),
        mode,
    )?;
    Ok(outcome)
}

#[allow(dead_code)] // Used by unit tests and suspend restore tests.
pub(crate) fn start_story_runtime_with_program(
    vfs: &VfsResource,
    runtime: &mut ScriptRuntimeState,
    bootstrap: ScriptBootstrap,
    user_settings: &crate::storage::UserSettings,
    program: Option<StoryProgram>,
) -> Result<(), String> {
    start_story_runtime_with_recovery(
        vfs,
        runtime,
        bootstrap,
        user_settings,
        program,
        SavedHistorySource::empty(),
        RecoveryMode::Strict,
    )?;
    Ok(())
}

pub(crate) fn start_story_runtime_with_recovery(
    vfs: &VfsResource,
    runtime: &mut ScriptRuntimeState,
    mut bootstrap: ScriptBootstrap,
    user_settings: &crate::storage::UserSettings,
    program: Option<StoryProgram>,
    saved_history: SavedHistorySource<'_>,
    mode: RecoveryMode,
) -> Result<(RecoveryOutcome, Option<PreparedHistory>), String> {
    runtime.recovered_presentation = None;
    runtime.restore_batch_size = 0;
    let checkpoint_program = match program {
        Some(retained)
            if bootstrap
                .snapshot
                .as_ref()
                .is_none_or(|saved| saved.matches_program(&retained)) =>
        {
            Some(retained)
        }
        // The live runtime may use the wider compatibility image for this
        // same entry, while the save was created from its ordinary closure.
        Some(retained) => compile_story_program(&vfs.0, &bootstrap.startup_script)
            .ok()
            .or(Some(retained)),
        None => compile_story_program(&vfs.0, &bootstrap.startup_script).ok(),
    };
    let checkpoint_error = if bootstrap.snapshot.is_some() {
        if let Some(program) = checkpoint_program.clone() {
            // Replay rebuilds these fields, so move the large checkpoint instead
            // of deep-cloning its heap and every saved caller before restoring it.
            let snapshot = bootstrap.snapshot.take();
            let replay = bootstrap.replay.take();
            bootstrap.values.clear();
            // Older checkpoints (and gotos retaining code outside an entry's
            // closure) used full-project coordinates. Never restore PCs against a
            // different layout, or clone the saved heap just to try another image.
            let widened = if snapshot
                .as_ref()
                .is_some_and(|saved| !saved.matches_program(&program))
            {
                super::project::compile_full_story_program(&vfs.0, &bootstrap.startup_script)
                    .ok()
                    .filter(|full| {
                        snapshot
                            .as_ref()
                            .is_some_and(|saved| saved.matches_program(full))
                    })
            } else {
                None
            };
            let checkpoint = ScriptBootstrap {
                snapshot,
                ..bootstrap.clone()
            };
            match start_checkpoint_runtime(
                vfs,
                runtime,
                checkpoint,
                user_settings,
                widened.unwrap_or(program),
            ) {
                Ok(()) => {
                    runtime.replay = replay;
                    return Ok((RecoveryOutcome::ExactCheckpoint, None));
                }
                Err(error) => {
                    bootstrap.replay = replay;
                    error
                }
            }
        } else {
            // Even if compiling `startup_script` failed (e.g. script deleted),
            // let replay recovery attempt local/session fallback and report a
            // coherent diagnostic if recovery cannot proceed.
            format!(
                "could not compile saved script `{}`",
                bootstrap.startup_script
            )
        }
    } else {
        "save has no VM checkpoint".into()
    };
    let recovered = replay_restore::prepare(
        vfs,
        bootstrap,
        user_settings,
        checkpoint_program,
        saved_history,
        mode,
    )
    .map_err(|error| format!("{checkpoint_error}\ndeterministic recovery failed: {error}"))?;
    start_checkpoint_runtime(
        vfs,
        runtime,
        recovered.bootstrap,
        user_settings,
        recovered.program,
    )?;
    runtime.recovered_presentation = Some(recovered.presentation);
    Ok((recovered.outcome, Some(recovered.history)))
}

pub(crate) fn canvas_size_from_vfs(vfs: &crate::vfs::HdpVfs) -> [f32; 2] {
    vfs.presentation_settings()
        .ok()
        .and_then(|settings| settings.canvas_size)
        .map(|[width, height]| [width as f32, height as f32])
        .unwrap_or(capabilities::DEFAULT_CANVAS_SIZE)
}

pub(super) fn start_checkpoint_runtime(
    vfs: &VfsResource,
    runtime: &mut ScriptRuntimeState,
    bootstrap: ScriptBootstrap,
    user_settings: &crate::storage::UserSettings,
    bytecode: StoryProgram,
) -> Result<(), String> {
    let ScriptBootstrap {
        replay,
        requires_exit_checkpoint: _,
        startup_script,
        values,
        snapshot,
        pending_ui_screen,
        pending_ui_arguments,
        ui_registry,
        mounted_ui_overlays,
        entry_baseline,
    } = bootstrap;
    let mut story = if let Some(snapshot) = snapshot {
        StoryRuntime::restore_with_modules(bytecode, snapshot, vfs.0.custom_modules())
            .map_err(|error| error.to_string())?
    } else {
        let mut story = StoryRuntime::new_with_modules(bytecode, vfs.0.custom_modules())
            .map_err(|error| error.to_string())?;
        let mut globals = capabilities::engine_globals(user_settings);
        for (name, value) in values {
            globals.insert(name, stored_value_to_hks(value));
        }
        story
            .set_globals(globals)
            .map_err(|error| error.to_string())?;
        story
    };
    story.set_canvas_size(canvas_size_from_vfs(&vfs.0));
    // Rewinding a checkpoint must not recycle identities from its discarded future.
    if let Some(previous) = runtime.retained_story() {
        story.preserve_operation_counter(previous);
    }
    let story_current_script = story
        .current_script()
        .map(str::to_owned)
        .or(Some(startup_script));
    let restored_boundary = story.restored_boundary_event();
    let mut overlay_restores = Vec::new();
    for (name, overlay) in &mounted_ui_overlays {
        if story.has_active_overlay_mount(name) {
            continue;
        }
        if name != DIALOGUE_OVERLAY && !story.mounted_ui_exists(name) {
            return Err(format!(
                "saved mounted UI `{name}` has no live instance owner"
            ));
        }
        overlay_restores.push(capabilities::StoryEffect::MountUiOverlay {
            name: name.clone(),
            component: std::sync::Arc::new(overlay.component.clone()),
            arguments: overlay
                .arguments
                .iter()
                .map(|value| story.decode_ui_payload(value))
                .collect::<Result<Vec<_>, _>>()?,
            lifetime: None,
        });
    }
    // Roots must exist before a restored teardown dispatch. An active initial
    // mount already recreates its own root and must not be seeded a second time.
    story.prepend_effects(overlay_restores);
    if let Some(boundary) = restored_boundary {
        story.enqueue_event(boundary);
    }
    runtime.start_story(story);
    runtime.entry_baseline = entry_baseline;
    runtime.replay = replay;
    runtime.replay_dialogue.clear();
    runtime.current_script = story_current_script;
    runtime.pending_ui_screen = pending_ui_screen;
    runtime.pending_ui_arguments = pending_ui_arguments;
    runtime.ui_registry = ui_registry;
    runtime.mounted_ui_overlays.clear();
    runtime.response_inbox.clear();
    Ok(())
}

pub(crate) fn capture_runtime_save_with_history(
    runtime: &ScriptRuntimeState,
    shared_state: &SceneSharedState,
    history: &crate::scene::DialogueHistoryState,
) -> Result<SaveGameData, StorageError> {
    capture_runtime_save_at_with_history(runtime, shared_state, history, None)
}

pub(crate) fn capture_runtime_storage_save(
    runtime: &ScriptRuntimeState,
    shared_state: &SceneSharedState,
    history: &crate::scene::DialogueHistoryState,
    done: ScriptRequestId,
) -> Result<SaveGameData, StorageError> {
    capture_runtime_save_at_with_history(runtime, shared_state, history, Some(done))
}

fn capture_runtime_save_at_with_history(
    runtime: &ScriptRuntimeState,
    shared_state: &SceneSharedState,
    history: &crate::scene::DialogueHistoryState,
    saved_request: Option<ScriptRequestId>,
) -> Result<SaveGameData, StorageError> {
    let mut data = capture_runtime_save_at(runtime, shared_state, saved_request)?;
    let (entries, records) = history.save_window();
    data.dialogue_history = entries.to_vec();
    data.history_records = records.to_vec();
    data.seek_cursor = history.seek.cursor(runtime.pending_request());
    data.seek_points = history.seek.points.clone();
    Ok(data)
}

pub(crate) fn capture_runtime_save(
    runtime: &ScriptRuntimeState,
    shared_state: &SceneSharedState,
) -> Result<SaveGameData, StorageError> {
    capture_runtime_save_at(runtime, shared_state, None)
}

fn capture_runtime_save_at(
    runtime: &ScriptRuntimeState,
    shared_state: &SceneSharedState,
    saved_request: Option<ScriptRequestId>,
) -> Result<SaveGameData, StorageError> {
    if let Some(diagnostic) = runtime.failure() {
        return Err(StorageError::InvalidSave(format!(
            "cannot save a failed session: {diagnostic}"
        )));
    }
    if runtime.composition.active() {
        return Err(StorageError::InvalidSave(
            "cannot checkpoint a frozen stage; finish the composition reveal first".into(),
        ));
    }
    if shared_state.0.exit_crossfade_pending {
        return Err(StorageError::InvalidSave(
            "cannot checkpoint an actor exit during an expression crossfade; wait for the outgoing parts to settle".into(),
        ));
    }
    let current_script = runtime
        .story()
        .and_then(StoryRuntime::entry_path)
        .map(str::to_owned)
        .or_else(|| runtime.current_script.clone())
        .unwrap_or_default();
    let snapshot = runtime
        .story()
        .map(|story| match saved_request {
            Some(request) => story.snapshot_after_storage_save(request),
            None => story.snapshot(),
        })
        .transpose()
        .map_err(|error| StorageError::InvalidSave(error.to_string()))?;
    let data = SaveGameData {
        replay: runtime.replay.clone(),
        version: crate::state::CURRENT_SAVE_VERSION,
        resume_script: current_script,
        scene: shared_state.0.clone(),
        vm_snapshot: snapshot,
        pending_ui_screen: runtime.pending_ui_screen.clone(),
        pending_ui_arguments: runtime.pending_ui_arguments.clone(),
        ui_registry: runtime.ui_registry.clone(),
        mounted_ui_overlays: runtime.mounted_ui_overlays.clone(),
        entry_baseline: runtime.entry_baseline.clone(),
        ..Default::default()
    };
    Ok(data)
}
