use std::collections::BTreeMap;

mod source;
pub(crate) mod tempo;
use EngineAudioSource as AudioSource;
pub use source::{EngineAudioLoader, EngineAudioSource};

use bevy::{
    audio::{ChannelCount, Decodable, SampleRate, Source},
    prelude::{Asset, Resource},
    reflect::TypePath,
};
use hiraku_script::hson;
use serde::Deserialize;
use thiserror::Error;

use crate::vfs::{HdpVfs, VfsError};

#[derive(Clone, Debug, Default, Resource)]
pub(crate) struct AudioCatalog {
    music: BTreeMap<String, AudioDefinition>,
    voices: BTreeMap<String, AudioDefinition>,
    sfx: BTreeMap<String, AudioDefinition>,
}

impl AudioCatalog {
    pub(crate) fn music_entries(&self) -> Vec<(String, String)> {
        self.music
            .iter()
            .map(|(id, def)| (id.clone(), def.path.clone()))
            .collect()
    }

    pub(crate) fn sfx_entries(&self) -> Vec<(String, String)> {
        self.sfx
            .iter()
            .map(|(id, def)| (id.clone(), def.path.clone()))
            .collect()
    }

    pub(crate) fn voice_entries(&self) -> Vec<(String, String)> {
        self.voices
            .iter()
            .map(|(id, def)| (id.clone(), def.path.clone()))
            .collect()
    }
}

#[derive(Clone, Debug)]
pub(crate) struct AudioDefinition {
    pub path: String,
    pub prelude: Option<String>,
    pub character: Option<String>,
}

/// Plays a one-shot prelude followed by an indefinitely decoded loop on one audio sink.
#[derive(Asset, Clone, Debug, TypePath)]
pub(crate) struct PreludeLoopAudio {
    prelude: AudioSource,
    loop_audio: AudioSource,
    looped: bool,
}

impl PreludeLoopAudio {
    pub(crate) fn new(prelude: AudioSource, loop_audio: AudioSource, looped: bool) -> Self {
        Self {
            prelude,
            loop_audio,
            looped,
        }
    }
}

type FileAudioDecoder = <AudioSource as Decodable>::Decoder;

pub(crate) struct PreludeLoopDecoder {
    prelude: Option<FileAudioDecoder>,
    loop_audio: AudioSource,
    loop_decoder: FileAudioDecoder,
    looped: bool,
}

impl Iterator for PreludeLoopDecoder {
    type Item = f32;

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(prelude) = self.prelude.as_mut() {
            if let Some(sample) = prelude.next() {
                return Some(sample);
            }
            self.prelude = None;
        }

        if let Some(sample) = self.loop_decoder.next() {
            return Some(sample);
        }
        if !self.looped {
            return None;
        }

        // Decoder has run out of samples,
        // we reset the loop decoder so that it can be played again.
        self.loop_decoder = self.loop_audio.decoder();
        self.loop_decoder.next()
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (0, None)
    }
}

impl Source for PreludeLoopDecoder {
    fn current_span_len(&self) -> Option<usize> {
        // This finite fallback makes rodio re-check format metadata at source boundaries.
        const MAX_SPAN_SAMPLES: usize = 10_240;
        let decoder = self.prelude.as_ref().unwrap_or(&self.loop_decoder);
        decoder
            .current_span_len()
            .or_else(|| decoder.size_hint().1)
            .map(|length| length.min(MAX_SPAN_SAMPLES))
            .or(Some(MAX_SPAN_SAMPLES))
    }

    fn channels(&self) -> ChannelCount {
        self.prelude
            .as_ref()
            .unwrap_or(&self.loop_decoder)
            .channels()
    }

    fn sample_rate(&self) -> SampleRate {
        self.prelude
            .as_ref()
            .unwrap_or(&self.loop_decoder)
            .sample_rate()
    }

    fn total_duration(&self) -> Option<std::time::Duration> {
        None
    }
}

impl Decodable for PreludeLoopAudio {
    type Decoder = PreludeLoopDecoder;

    fn decoder(&self) -> Self::Decoder {
        PreludeLoopDecoder {
            prelude: Some(self.prelude.decoder()),
            loop_audio: self.loop_audio.clone(),
            loop_decoder: self.loop_audio.decoder(),
            looped: self.looped,
        }
    }
}

impl AudioCatalog {
    pub(crate) fn resolve_music(&self, name: &str) -> Option<&AudioDefinition> {
        self.music.get(name)
    }

    pub(crate) fn resolve_voice(&self, name: &str) -> Option<&AudioDefinition> {
        self.voices.get(name)
    }

    pub(crate) fn resolve_sfx(&self, name: &str) -> Option<&AudioDefinition> {
        self.sfx.get(name)
    }

    pub(crate) fn resolve_music_path(&self, path: &str) -> Option<&AudioDefinition> {
        self.music
            .values()
            .find(|definition| definition.path == path)
    }

    pub(crate) fn voice_characters(&self) -> std::sync::Arc<BTreeMap<String, String>> {
        std::sync::Arc::new(
            self.voices
                .iter()
                .filter_map(|(name, definition)| {
                    definition
                        .character
                        .as_ref()
                        .map(|character| (name.clone(), character.clone()))
                })
                .collect(),
        )
    }
}

#[derive(Debug, Error)]
pub(crate) enum AudioCatalogError {
    #[error("failed to read audio data: {0}")]
    Read(#[from] VfsError),
    #[error("failed to load audio data `{path}`: {message}")]
    Data { path: String, message: String },
}

#[derive(Debug, Deserialize)]
struct AudioFile {
    name: String,
    audio: String,
    #[serde(default)]
    prelude: Option<String>,
}

pub(crate) fn load_audio_catalog(vfs: &HdpVfs) -> Result<AudioCatalog, AudioCatalogError> {
    let voice_directory = vfs.load_voice_dir_path(None)?;
    Ok(AudioCatalog {
        music: load_channel(vfs, &vfs.load_bgm_dir_path(None)?, ".music.hson")?,
        voices: load_voice_channel(vfs, &voice_directory)?,
        sfx: load_sfx_definitions(vfs)?,
    })
}

pub(crate) fn load_sfx_definitions(vfs: &HdpVfs) -> Result<BTreeMap<String, AudioDefinition>, AudioCatalogError> {
    load_channel(vfs, &vfs.load_soundeffects_dir_path(None)?, ".sfx.hson")
}

#[derive(Debug, Deserialize)]
struct VoiceCollectionFile {
    // Optional voice mixer character/group applied to entries without an explicit `char`.
    #[serde(default, rename = "char")]
    character: Option<String>,
    voices: Vec<CharacterVoiceEntry>,
}

#[derive(Debug, Deserialize)]
struct CharacterVoiceEntry {
    name: String,
    file: String,
    #[serde(default, rename = "char")]
    character: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum VoiceDescriptor {
    Collection(VoiceCollectionFile),
    Single(AudioFile),
}

fn load_voice_channel(
    vfs: &HdpVfs,
    directory: &str,
) -> Result<BTreeMap<String, AudioDefinition>, AudioCatalogError> {
    let mut definitions = BTreeMap::new();
    let mut paths = match vfs.list_files_recursive(directory) {
        Ok(paths) => paths,
        Err(VfsError::NotFound(_)) => return Ok(definitions),
        Err(error) => return Err(error.into()),
    };
    paths.retain(|path| path.ends_with(".voice.hson") || path.ends_with(".voices.hson"));
    paths.sort();

    for descriptor_path in paths {
        let source = vfs.read_text(&descriptor_path)?;
        let descriptor: VoiceDescriptor =
            hson::from_str(&source).map_err(|error| AudioCatalogError::Data {
                path: descriptor_path.clone(),
                message: error.render_with_options(
                    &descriptor_path,
                    &source,
                    hiraku_script::RenderOptions::terminal(),
                ),
            })?;
        let (collection_character, voices) = match descriptor {
            VoiceDescriptor::Collection(file) => (file.character, file.voices),
            VoiceDescriptor::Single(file) => (
                None,
                vec![CharacterVoiceEntry {
                    name: file.name,
                    file: file.audio,
                    character: None,
                }],
            ),
        };
        for voice in voices {
            let definition = AudioDefinition {
                path: vfs.resolve_path(Some(&descriptor_path), &voice.file),
                prelude: None,
                character: voice.character.or_else(|| collection_character.clone()),
            };
            if definitions.insert(voice.name.clone(), definition).is_some() {
                return Err(AudioCatalogError::Data {
                    path: descriptor_path.clone(),
                    message: format!("audio `{}` is defined more than once", voice.name),
                });
            }
        }
    }
    Ok(definitions)
}

fn load_channel(
    vfs: &HdpVfs,
    directory: &str,
    extension: &str,
) -> Result<BTreeMap<String, AudioDefinition>, AudioCatalogError> {
    let mut paths = match vfs.list_files_recursive(directory) {
        Ok(paths) => paths,
        Err(VfsError::NotFound(_)) => return Ok(BTreeMap::new()),
        Err(error) => return Err(error.into()),
    };
    paths.retain(|path| path.ends_with(extension));
    paths.sort();

    let mut definitions = BTreeMap::new();
    for descriptor_path in paths {
        let source = vfs.read_text(&descriptor_path)?;
        let file: AudioFile = hson::from_str(&source).map_err(|error| AudioCatalogError::Data {
            path: descriptor_path.clone(),
            message: error.render_with_options(
                &descriptor_path,
                &source,
                hiraku_script::RenderOptions::terminal(),
            ),
        })?;
        let definition = AudioDefinition {
            path: vfs.resolve_path(Some(&descriptor_path), &file.audio),
            prelude: file
                .prelude
                .as_deref()
                .map(|path| vfs.resolve_path(Some(&descriptor_path), path)),
            character: None,
        };
        if definitions.insert(file.name.clone(), definition).is_some() {
            return Err(AudioCatalogError::Data {
                path: descriptor_path,
                message: format!("audio `{}` is defined more than once", file.name),
            });
        }
    }
    Ok(definitions)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_collections_allow_chapters_and_character_metadata() {
        for (metadata, expected_first) in [("", None), ("char: \"alice\",", Some("alice"))] {
            let source = format!(
                r#".{{ {metadata} voices: [
                .{{ name: "alice/001", file: "alice_001.opus" }},
                .{{ name: "bob/001", file: "bob_001.opus", char: "bob" }}
            ] }}"#
            );
            let descriptor: VoiceDescriptor = hson::from_str(&source)
                .expect("voice collection should accept optional character metadata");
            let VoiceDescriptor::Collection(collection) = descriptor else {
                panic!("expected a voice collection");
            };
            assert_eq!(collection.character.as_deref(), expected_first);
            assert_eq!(collection.voices.len(), 2);
            assert_eq!(collection.voices[0].character, None);
            assert_eq!(collection.voices[1].file, "bob_001.opus");
            assert_eq!(collection.voices[1].character.as_deref(), Some("bob"));
        }
        assert!(
            hson::from_str::<VoiceDescriptor>(r#".{ voices: [.{ name: "alice/001" }] }"#).is_err(),
            "missing audio file must remain an error"
        );
    }

    #[test]
    fn loads_audio_aliases_from_hks_descriptors() {
        let root = std::env::temp_dir().join(format!("hiraku-audio-test-{}", std::process::id()));
        std::fs::create_dir_all(root.join("bgm")).unwrap();
        std::fs::create_dir_all(root.join("voice")).unwrap();
        std::fs::create_dir_all(root.join("soundeffects")).unwrap();
        std::fs::write(root.join("settings.hson"), ".{}").unwrap();
        std::fs::write(
            root.join("bgm/title.music.hson"),
            ".{ name: \"title\", prelude: \"TitlePrelude.ogg\", audio: \"Title.ogg\" }",
        )
        .unwrap();
        std::fs::write(
            root.join("voice/alice_001.voice.hson"),
            ".{ name: \"alice/001\", audio: \"alice_001.ogg\" }",
        )
        .unwrap();
        std::fs::write(
            root.join("voice/alice.voice.hson"),
            r#".{
                char: "alice",
                voices: [
                    .{ name: "voice/scene01/hash1", file: "hash1.ogg" },
                    .{ name: "voice/scene01/hash2", file: "hash2.ogg" }
                ]
            }"#,
        )
        .unwrap();
        std::fs::write(
            root.join("voice/chapter.voices.hson"),
            r#".{ voices: [.{ name: "bob/001", file: "bob_001.opus" }] }"#,
        )
        .expect("write chapter voice collection");
        std::fs::write(
            root.join("soundeffects/click.sfx.hson"),
            ".{ name: \"ui/click\", audio: \"click.wav\" }",
        )
        .unwrap();

        let vfs = HdpVfs::new_with_config(&root, "settings.hson", "startup.hks");
        let catalog = load_audio_catalog(&vfs).unwrap();
        assert_eq!(
            catalog
                .resolve_voice("bob/001")
                .expect("chapter voice")
                .path,
            "voice/bob_001.opus"
        );
        crate::validate_audio_catalog(&root, "settings.hson")
            .expect("offline validation uses the same collection schema");
        assert_eq!(
            catalog.resolve_music("title").unwrap().path,
            "bgm/Title.ogg"
        );
        assert_eq!(
            catalog.resolve_music("title").unwrap().prelude.as_deref(),
            Some("bgm/TitlePrelude.ogg")
        );
        assert_eq!(
            catalog.resolve_voice("alice/001").unwrap().path,
            "voice/alice_001.ogg"
        );
        assert_eq!(
            catalog.resolve_voice("voice/scene01/hash1").unwrap().path,
            "voice/hash1.ogg"
        );
        assert_eq!(
            catalog.resolve_sfx("ui/click").unwrap().path,
            "soundeffects/click.wav"
        );

        std::fs::write(
            root.join("voice/invalid.voices.hson"),
            r#".{ voices: [.{ name: "bob/missing" }] }"#,
        )
        .expect("write invalid descriptor fixture");
        let error = crate::validate_audio_catalog(&root, "settings.hson")
            .expect_err("offline validation must reject invalid descriptors");
        assert!(error.contains("invalid.voices.hson"), "{error}");
        let _ = std::fs::remove_dir_all(root);
    }
}
