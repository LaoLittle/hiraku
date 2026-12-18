use crate::{script::capabilities::StoryEffect, vfs::VfsResource};

/// A reconstruction batch, dispatched through the normal ECS effect boundary.
/// It is deliberately not the saved presentation: current scripts define it.
#[derive(Default)]
pub(crate) struct Presentation {
    pub effects: Vec<StoryEffect>,
    pub dialogue: Option<crate::state::DialogueSnapshot>,
    pub printer_visible: Option<bool>,
    pub actor_blurs: std::collections::BTreeMap<String, crate::script::actor_blur::ActorBlur>,
    pub actor_tints: std::collections::BTreeMap<String, crate::script::actor_tint::ActorTint>,
    pub actor_color_grades: std::collections::BTreeMap<String, crate::script::actor_color_grade::ActorColorGrade>,
    pub story_loops: std::collections::BTreeMap<String, crate::scene::story_loops::LoopSnapshot>,
    pictures: std::collections::BTreeMap<String, crate::scene::pictures::PictureState>,
    camera_shake: Option<crate::render::camera::CameraShakeSpec>,
}

impl Presentation {
    pub(super) fn record(
        &mut self,
        mut effect: StoryEffect,
        path: &str,
        vfs: &VfsResource,
    ) -> Result<(), String> {
        use crate::scene::pictures::PictureCommand as Picture;
        use crate::stage::StageRuntimeCommand as Spatial;
        use StoryEffect::*;
        let instant = crate::script::animation::AnimationSpec::Linear(0.0, false);
        let new_line = matches!(effect, Say { new_line: true, .. });
        match &mut effect {
            Say { speaker, text, voice, summary, .. } | PresentDialogue { speaker, text, voice, summary, .. } => {
                self.printer_visible = Some(true);
                self.dialogue.get_or_insert_with(Default::default).publish(crate::state::DialogueSnapshot {
                    speaker: std::mem::take(speaker),
                    text: std::mem::take(text),
                    voice: std::mem::take(voice),
                    summary: summary.take(),
                }, new_line);
                return Ok(());
            }
            ContinueDialogue { text, .. } => {
                self.printer_visible = Some(true);
                self.dialogue
                    .get_or_insert_with(Default::default)
                    .text
                    .push_str(text);
                return Ok(());
            }
            ShowPrinter => {
                self.printer_visible = Some(true);
                return Ok(());
            }
            HidePrinter { clear, .. } => {
                self.printer_visible = Some(false);
                if *clear && let Some(page) = &mut self.dialogue {
                    page.clear();
                }
                return Ok(());
            }
            ClearDialogueText => {
                if let Some(page) = &mut self.dialogue { page.clear(); }
                return Ok(());
            }
            ShowCharacter {
                placement_animation,
                ..
            } => *placement_animation = Some(instant),
            HideCharacter { actor_id, duration, .. } => {
                *duration = std::time::Duration::ZERO;
                let target = actor_id.clone();
                self.effects.retain(|e| {
                    !matches!(
                        e,
                        ActorClipMotion { actor_id: old, .. }
                            if target.as_deref().is_none_or(|id| id == old)
                    )
                });
            }
            StopBgm { duration } => *duration = std::time::Duration::ZERO,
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
                        *duration = Some(std::time::Duration::ZERO);
                        let target = actor_id.clone();
                        self.effects.retain(|e| {
                            !matches!(e, ActorClipMotion { actor_id: old, .. } if old == &target)
                        });
                    }
                    ActorClipMotionKind::OneShot => {
                        return Ok(());
                    }
                    ActorClipMotionKind::Clear => {
                        let target = actor_id.clone();
                        self.effects.retain(|e| {
                            !matches!(e, ActorClipMotion { actor_id: old, .. } if old == &target)
                        });
                        return Ok(());
                    }
                }
            }
            ActorBlur {
                actor_id, radius, ..
            } => {
                let mut blur =
                    crate::script::actor_blur::ActorBlur::new(*radius, *radius, instant, None);
                blur.advance(0.0);
                self.actor_blurs.insert(actor_id.clone(), blur);
                return Ok(());
            }
            ActorTint {
                actor_id, color, ..
            } => {
                let mut tint =
                    crate::script::actor_tint::ActorTint::new(*color, *color, instant, None);
                tint.advance(0.0);
                self.actor_tints.insert(actor_id.clone(), tint);
                return Ok(());
            }
            ActorColorGrade {
                actor_id, grade, ..
            } => {
                let mut color_grade =
                    crate::script::actor_color_grade::ActorColorGrade::new(*grade, *grade, instant, None);
                color_grade.advance(0.0);
                self.actor_color_grades.insert(actor_id.clone(), color_grade);
                return Ok(());
            }
            SetBackground { fade_in, .. } | PlayBgm { fade_in, .. } => *fade_in = None,
            StopSfxChannel { channel, .. } => {
                self.effects.retain(|e| !matches!(e, PlayBgm { channel: Some(name), .. } if name == channel));
                return Ok(());
            }
            SetSfxChannelVolume { channel, volume, .. } => {
                if let Some(PlayBgm { volume: gain, .. }) = self.effects.iter_mut()
                    .find(|e| matches!(e, PlayBgm { channel: Some(name), .. } if name == channel)) {
                    *gain = *volume;
                }
                return Ok(());
            }
            SetBgmVolume { volume, .. } => {
                if let Some(PlayBgm { volume: gain, .. }) = self.effects.iter_mut()
                    .find(|e| matches!(e, PlayBgm { channel: None, .. })) {
                    *gain = *volume;
                }
                return Ok(());
            }
            SetCurtain { duration, .. } => *duration = None,
            SetCamera { duration, .. } => *duration = std::time::Duration::ZERO,
            SetPersistentCameraShake(spec) => {
                self.camera_shake = *spec;
                return Ok(());
            }
            ShakeCamera { .. } => {
                // Finite motion is transient, but it still replaced the previous shake.
                self.camera_shake = None;
                return Ok(());
            }
            Spatial(command) => match command {
                Spatial::Open { path: target, .. } => {
                    *target = vfs.0.resolve_path(Some(path), target)
                }
                Spatial::Camera { animation, .. }
                | Spatial::View { animation, .. }
                | Spatial::Shake { animation, .. } => *animation = instant,
                Spatial::Play { looping: false, .. } => return Ok(()),
                Spatial::Play { looping: true, .. } => (),
                Spatial::Close { .. }
                | Spatial::Place { .. }
                | Spatial::Clip { .. }
                | Spatial::LightColor { .. } => (),
                Spatial::Effect { .. } => (),
            },
            Picture(command) => match command {
                Picture::Show { seconds, .. }
                | Picture::Transform { seconds, .. }
                | Picture::Hide { seconds, .. }
                | Picture::Exit { seconds, .. }
                | Picture::Tint { seconds, .. }
                | Picture::Blur { seconds, .. } => *seconds = 0.0,
                Picture::Oscillate { .. } | Picture::AnimateX { .. } => return Ok(()),
                Picture::Pivot { .. }
                | Picture::PostProcess { .. }
                | Picture::Blend { .. }
                | Picture::Shader { .. }
                | Picture::StartJitter { .. }
                | Picture::Noise { .. }
                | Picture::Clear
                | Picture::StopMotion { .. } => (),
            },
            WaitPictureReady(id) => {
                // Historical waits have no GPU surface in the replay fold. Validate
                // the named subject; a live, restored wait reacquires its own assets.
                return if self.pictures.contains_key(id) { Ok(()) } else {
                    Err(format!("picture `{id}` does not exist"))
                };
            }
            StopActorMotion { actor_id } => {
                let target = actor_id.clone();
                self.effects.retain(|e| {
                    !matches!(e, ActorClipMotion { actor_id: old, .. } if old == &target)
                });
            }
            PostProcess { .. }
            | LayerShader { .. }
            | SceneTitles(_)
            | Clip(_)
            | SetActorDepth { .. }
            | StartActorJitter { .. }
            | DialogueSpeed(_)
            | VoicePaused(_) => (),
            // Input, persistence, transient audio and notifications must not be replayed into ECS.
            InputMode(_)
            | Composition(_)
            | MarkScene { .. }
            | MovieBackground { .. }
            | StopMovie { .. }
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
        if let Picture(command) = effect {
            use crate::scene::clipping::ClipCommand;
            let clear_clips = match &command {
                Picture::Clear => Some(None),
                Picture::Hide { id, .. } | Picture::Exit { id, .. } => Some(Some(id.clone())),
                _ => None,
            };
            crate::scene::pictures::apply_picture_command(&mut self.pictures, command)?;
            if let Some(target) = clear_clips {
                self.effects.retain(|e| {
                    !matches!(
                        e,
                        Clip(ClipCommand::Picture { id, .. })
                            if target.as_deref().is_none_or(|target| target == id)
                    )
                });
            }
            return Ok(());
        }
        // Only the final music selection is relevant. Never start all earlier tracks.
        if let PlayBgm { channel, .. } = &effect {
            self.effects.retain(|previous| !match previous {
                PlayBgm { channel: old, .. } => old == channel,
                StopBgm { .. } => channel.is_none(),
                _ => false,
            });
        } else if matches!(effect, StopBgm { .. }) {
            self.effects.retain(|previous| !matches!(previous, PlayBgm { channel: None, .. } | StopBgm { .. }));
        }
        self.effects.push(effect);
        Ok(())
    }

    pub(super) fn finish(mut self) -> Self {
        use crate::scene::pictures::PictureCommand;
        if let Some(spec) = self.camera_shake {
            self.effects.push(StoryEffect::SetPersistentCameraShake(Some(spec)));
        }
        // Materialize only pictures which still exist at the destination. This
        // avoids loading every historical background while rebuilding the scene.
        for (_, picture) in std::mem::take(&mut self.pictures) {
            let id = picture.id;
            self.effects
                .push(StoryEffect::Picture(PictureCommand::Show {
                    id: id.clone(),
                    path: picture.path,
                    view: picture.view,
                    dissolve: picture.dissolve,
                    post_process: Some(picture.post_process),
                    blend_mode: picture.blend_mode,
                    shader: picture.shader,
                    video: picture.video,
                    replace: false,
                    screen_space: picture.screen_space,
                    size: picture.size,
                    slice: picture.slice,
                    color: Some(picture.tint),
                    rect: picture.rect,
                    position: picture.position,
                    scale: picture.scale,
                    rotation: picture.rotation,
                    layer: picture.layer,
                    seconds: 0.0,
                    ease: Default::default(),
                }));
            self.effects
                .push(StoryEffect::Picture(PictureCommand::Pivot {
                    id: id.clone(),
                    pivot: picture.pivot,
                }));
            if let Some(jitter) = picture.jitter {
                self.effects.push(StoryEffect::Picture(PictureCommand::StartJitter {
                    id: id.clone(), spec: jitter.spec,
                }));
            }
            if let Some(noise) = picture.noise {
                self.effects
                    .push(StoryEffect::Picture(PictureCommand::Noise {
                        id,
                        grid: noise.grid,
                        interval: noise.interval,
                    }));
            }
        }
        self
    }
}
