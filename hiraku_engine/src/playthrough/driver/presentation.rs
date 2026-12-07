//! The headless host checks package references and authored durations. It never decodes
//! media or claims that a renderer, mixer, or stage animation reached its final frame.
use std::{collections::{HashMap, HashSet}, time::Duration};

use crate::{audio::AudioCatalog, movie::MovieCatalog, scene::pictures::PictureCommand as Picture,
    script::{animation::AnimationSpec, capabilities::StoryEffect as E, story::script_command_from_effect},
    stage::StageRuntimeCommand as Stage, texture::TextureCatalog, vfs::HdpVfs};

pub(in crate::playthrough) struct Catalogs {
    audio: AudioCatalog,
    movies: MovieCatalog,
    files: HashSet<String>,
    // A scripted walkthrough is strict about missing task audio and character
    // definitions. The older adaptive runner follows the runtime's SFX warning.
    characters: Option<crate::character::CharacterCatalog>,
    stages: HashMap<String, crate::stage::StageDefinition>,
}

impl Catalogs {
    pub(super) fn load(vfs: &HdpVfs, startup: &str, textures: &TextureCatalog, strict: bool) -> Result<Self, String> {
        let root = crate::vfs::split_hdp_asset_path(startup).map(|(archive, _)| archive).unwrap_or_default();
        let catalogs = Self {
            audio: crate::audio::load_audio_catalog(vfs).map_err(|e| e.to_string())?,
            movies: crate::movie::load_movie_catalog(vfs).map_err(|e| e.to_string())?,
            files: vfs.list_files_recursive(&root).map_err(|e| e.to_string())?.into_iter().collect(),
            characters: if strict { Some(crate::character::load_character_catalog(vfs).map_err(|e| e.to_string())?) } else { None },
            stages: HashMap::new(),
        };
        if strict {
            for path in textures.image_paths() { catalogs.file(path)?; }
            for path in vfs.load_font_paths().map_err(|e| e.to_string())? { catalogs.file(&path)?; }
            for character in catalogs.characters.iter().flat_map(|catalog| catalog.characters.values()) {
                for part in &character.parts { catalogs.file(&part.path)?; }
            }
        }
        Ok(catalogs)
    }

    pub(in crate::playthrough) fn voice_characters(&self) -> std::sync::Arc<std::collections::BTreeMap<String, String>> {
        self.audio.voice_characters()
    }

    pub(super) fn voice_character(&self, name: &str) -> Option<&str> {
        self.audio.resolve_voice(name).and_then(|d| d.character.as_deref())
    }

    pub(super) fn stage(&mut self, vfs: &HdpVfs, origin: &str, state: &mut Option<crate::stage::StageSnapshot>, mut command: Stage) -> Result<Option<Duration>, String> {
        if let Stage::Open { path, .. } = &mut command { *path = vfs.resolve_path(Some(origin), path); }
        let path = match &command {
            Stage::Open { path, .. } => path,
            _ => &state.as_ref().ok_or("stage operation without an open stage")?.path,
        };
        if !self.stages.contains_key(path) {
            let bytes = vfs.read_bytes(path).map_err(|e| e.to_string())?;
            let definition: crate::stage::StageDefinition = hiraku_script::hson::from_slice(&bytes).map_err(|e| format!("{path}: {e}"))?;
            definition.validate().map_err(|e| format!("{path}: {e}"))?;
            if let Some(model) = &definition.scene {
                let file = model.split('#').next().unwrap_or(model);
                self.file(&vfs.resolve_path(Some(path), file))?;
            }
            self.stages.insert(path.clone(), definition);
        }
        let stage = &self.stages[path];
        let duration = match &command {
            Stage::Play { name, looping, .. } => {
                let clip = stage.animations.get(name).ok_or_else(|| format!("{path}: unknown stage animation {name}"))?;
                (!*looping).then(|| Duration::from_secs_f32(clip.duration))
            }
            Stage::Camera { name, .. } if !stage.cameras.contains_key(name) => return Err(format!("{path}: unknown camera {name}")),
            Stage::Effect { name, .. } if !stage.effects.contains_key(name) => return Err(format!("{path}: unknown effect {name}")),
            Stage::LightColor { name, .. } if !stage.lights.contains_key(name) => return Err(format!("{path}: unknown light {name}")),
            Stage::Place { anchor, .. } if !stage.anchors.contains_key(anchor) => return Err(format!("{path}: unknown anchor {anchor}")),
            _ => None,
        };
        crate::stage::StageSnapshot::apply(state, command)?;
        Ok(duration)
    }

    pub(super) fn file(&self, path: &str) -> Result<(), String> {
        if self.files.contains(path) { Ok(()) } else { Err(format!("asset file not found: {path}")) }
    }

    fn movie(&self, vfs: &HdpVfs, origin: Option<&str>, name: &str) -> Result<(), String> {
        if let Some(movie) = self.movies.resolve(name) { return self.file(&movie.path); }
        let lower = name.to_ascii_lowercase();
        if [".mkv", ".webm", ".mkva", ".webma", ".mp4"].iter().any(|ext| lower.ends_with(ext)) {
            return self.file(&vfs.resolve_path(origin, name));
        }
        Err(format!("undefined movie: {name}"))
    }

    pub(in crate::playthrough) fn voice(&self, name: &str) -> Result<(), String> {
        let voice = self.audio.resolve_voice(name).ok_or_else(|| format!("undefined voice: {name}"))?;
        self.file(&voice.path)
    }

    pub(in crate::playthrough) fn sfx(&self, name: &str) -> Result<(), String> {
        let def = self.audio.resolve_sfx(name).ok_or_else(|| format!("undefined UI sound: {name}"))?;
        self.file(&def.path)?;
        if let Some(prelude) = &def.prelude { self.file(prelude)?; }
        Ok(())
    }

    pub(super) fn picture(&self, textures: &TextureCatalog, command: Picture,
        scene: &mut crate::state::SceneSnapshot) -> Result<(), String> {
        use crate::script::story::{ScriptCommand, StageCommand};
        let ScriptCommand::Stage(StageCommand::Picture(mut command)) =
            script_command_from_effect(E::Picture(command), Some(textures))? else { unreachable!() };
        if let Picture::Show { path, video, dissolve, .. } = &mut command {
            if let Some(video) = video {
                let movie = self.movies.resolve(path).ok_or_else(|| format!("undefined movie: {path}"))?;
                *path = movie.path.clone();
                video.layout = movie.layout;
            }
            self.file(path)?;
            if let Some(dissolve) = dissolve { self.file(&dissolve.path)?; }
        }
        crate::scene::pictures::apply_picture_command(&mut scene.pictures, command)
    }

    pub(super) fn dispatch(&self, vfs: &HdpVfs, origin: Option<&str>, textures: &TextureCatalog, effect: E, is_task: bool) -> Result<(), String> {
        match &effect {
            E::PlayBgm { path, .. } | E::PlaySfx { path, .. } | E::PlaySfxChannel { path, .. }
            | E::PlayVoice { path, .. } | E::PlayGuide(path) => {
                let def = match &effect {
                    E::PlayBgm { .. } => self.audio.resolve_music(path),
                    E::PlayVoice { .. } | E::PlayGuide(_) => self.audio.resolve_voice(path),
                    _ => self.audio.resolve_sfx(path),
                };
                let Some(def) = def else {
                    // Mirror command_runtime::ingress: a missing task SFX completes without
                    // playback. A missing immediate SFX still fails the runtime.
                    if self.characters.is_none() && is_task && matches!(effect, E::PlaySfx { .. } | E::PlaySfxChannel { .. }) {
                        eprintln!("WARN missing task SFX: {path} at {origin:?}");
                        return Ok(());
                    }
                    return Err(format!("undefined audio: {path}"));
                };
                self.file(&def.path)?;
                if let Some(prelude) = &def.prelude { self.file(prelude)?; }
                Ok(())
            }
            E::MovieBackground { path, .. } => self.movie(vfs, origin, path),
            E::ShowCharacter { character_name, expressions, .. } if self.characters.is_some() => {
                let actor = self.characters.as_ref().and_then(|c| c.characters.get(character_name))
                    .ok_or_else(|| format!("undefined character: {character_name}"))?;
                actor.parts_for_expressions(expressions)?;
                script_command_from_effect(effect, Some(textures)).map(|_| ())
            }
            E::Clip(crate::scene::clipping::ClipCommand::Define { region, .. }) if self.characters.is_some() && region.mask.is_some() => {
                let key = region.mask.as_deref().expect("mask present");
                let mask = textures.resolve(key).ok_or_else(|| format!("undefined clip texture: {key}"))?;
                self.file(&mask.path)
            }
            E::Delay { .. } => Ok(()),
            // This is the production texture/mask resolver, including atlas constraints.
            _ => script_command_from_effect(effect, Some(textures)).map(|_| ()),
        }
    }
}

#[derive(Debug)]
pub(super) enum Pacing {
    Time(Duration),
    CameraShake(Duration),
    Dialogue,
    Repeating(String),
}

fn animation(spec: &AnimationSpec, channel: impl FnOnce() -> String) -> Pacing {
    if spec.repeat { Pacing::Repeating(channel()) } else { Pacing::Time(Duration::from_secs_f64(spec.seconds)) }
}

// Return completion timing, not a real decoder duration. A media endpoint without an
// authored duration signals synthetic completion at the next virtual presentation frame.
pub(super) fn pacing(effect: &E) -> Pacing {
    let time = match effect {
        E::Say { .. } | E::ContinueDialogue { .. } => return Pacing::Dialogue,
        E::ShakeCamera { duration, .. } => return Pacing::CameraShake(*duration),
        E::HidePrinter { duration, .. } => duration.unwrap_or_default(),
        E::StopMovie { duration, .. }
        | E::StopBgm { duration } | E::StopSfxChannel { duration, .. }
        | E::SetBgmVolume { duration, .. }
        | E::Delay { duration, .. } | E::UnmountUiOverlay { duration, .. } | E::SetCamera { duration, .. } => *duration,
        E::SetSfxChannelVolume { seconds, .. } => Duration::from_secs_f64(*seconds),
        E::SetBackground { fade_in, .. } | E::PlayBgm { fade_in, .. } => fade_in.unwrap_or_default(),
        E::SetCurtain { duration, .. } => duration.unwrap_or_default(),
        E::MountUiOverlay { lifetime, .. } => lifetime.unwrap_or_default(),
        E::Spatial(Stage::Camera { id, view, animation: spec, .. }) => return animation(spec, || format!("camera:{id}:{view}")),
        E::Spatial(Stage::View { id, view, animation: spec, .. }) => return animation(spec, || format!("view:{id}:{view}")),
        E::Spatial(Stage::Shake { id, view, animation: spec, .. }) => return animation(spec, || format!("shake:{id}:{view}")),
        E::Spatial(Stage::Play { id, looping: true, .. }) => return Pacing::Repeating(format!("stage:{id}")),
        E::PlaySfxChannel { channel, looped: true, .. } => return Pacing::Repeating(format!("sfx:{channel}")),
        E::Picture(Picture::Oscillate { seconds, .. } | Picture::Tint { seconds, .. } | Picture::Blur { seconds, .. }
            | Picture::Show { seconds, .. } | Picture::Transform { seconds, .. } | Picture::Hide { seconds, .. } | Picture::Exit { seconds, .. }) => Duration::from_secs_f64(*seconds),
        E::Picture(Picture::AnimateX { offsets, step_seconds, .. }) => Duration::from_secs_f64(*step_seconds * offsets.len() as f64),
        _ => Duration::ZERO,
    };
    Pacing::Time(time)
}

pub(super) fn replaces(effect: &E, channel: &str) -> bool {
    match effect {
        E::PlaySfxChannel { channel: ch, .. } | E::StopSfxChannel { channel: ch, .. } => channel.strip_prefix("sfx:") == Some(ch),
        E::Spatial(Stage::Play { id, .. } | Stage::Close { id }) => channel == format!("stage:{id}"),
        E::Spatial(Stage::Camera { id, view, .. }) => channel == format!("camera:{id}:{view}"),
        E::Spatial(Stage::View { id, view, .. }) => channel == format!("view:{id}:{view}"),
        E::Spatial(Stage::Shake { id, view, .. }) => channel == format!("shake:{id}:{view}"),
        _ => false,
    }
}
