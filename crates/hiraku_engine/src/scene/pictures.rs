//! Named scene-space pictures. Identity, placement and animation survive saves.
use crate::scene::{BTreeMap, BackgroundLayer, HashSet, SceneSharedState, WorldSprite};
use crate::script::actor_motion::{JitterSpec, JitterState};
use bevy::prelude::*;
use serde::{Deserialize, Serialize};

/// Composition membership is independent of depth and resource identity.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum PictureView {
    #[default]
    Scene,
    Background,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PictureState {
    #[serde(default)]
    pub(crate) view: PictureView,
    #[serde(default)]
    pub(crate) video: Option<PictureVideo>,
    /// Last applied clip, retained with outgoing backing layers during replacement.
    pub(crate) resolved_clip: Option<super::clipping::ClipRegion>,
    #[serde(default)]
    pub(crate) screen_space: bool,
    /// Outgoing layers retain their own motion until the incoming image is
    /// ready and its entrance finishes. Owned by this replacement.
    #[serde(default)]
    pub(crate) previous: Vec<PictureState>,
    #[serde(default)]
    pub(crate) size: Option<[f32; 2]>,
    #[serde(default)]
    pub(crate) slice: Option<[f32; 4]>,
    pub(crate) tint: [f32; 4],
    pub(crate) tint_tween: Option<PictureTint>,
    #[serde(default)]
    pub(crate) post_process: crate::effect::post_process::EffectParameters,
    #[serde(default)]
    pub(crate) blend_mode: crate::render::world_sprite::PictureBlendMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) shader: Option<crate::effect::catalog::CustomEffectState>,
    #[serde(default)]
    pub(crate) noise: Option<PictureNoise>,
    #[serde(default)]
    pub(crate) blur_tween: Option<PictureBlur>,
    pub(crate) id: String,
    pub(crate) path: String,
    pub(crate) rect: Option<[f32; 4]>,
    /// Pivot position in virtual-screen percentages; offscreen values allowed.
    pub(crate) position: [f32; 2],
    /// Normalized bottom-left pivot; placement identifies this point.
    #[serde(default = "center_pivot")]
    pub(crate) pivot: [f32; 2],
    #[serde(deserialize_with = "saved_scale::axes")]
    pub(crate) scale: [f32; 2],
    pub(crate) rotation: f32,
    pub(crate) layer: f32,
    pub(crate) alpha: f32,
    pub(crate) motion: Option<PictureMotion>,
    #[serde(default)]
    pub(crate) jitter: Option<JitterState>,
    #[serde(default)]
    pub(crate) fade: Option<PictureFade>,
    #[serde(default)]
    pub(crate) dissolve: Option<PictureDissolve>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct PictureDissolve {
    pub(crate) path: String,
    pub(crate) softness: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct PictureVideo {
    pub(crate) layout: hiraku_video::AlphaLayout,
    pub(crate) looping: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct PictureNoise {
    pub(crate) grid: [u32; 2],
    pub(crate) interval: f64,
    pub(crate) elapsed: f64,
}

impl PictureNoise {
    fn parameters(&self) -> Vec3 {
        Vec3::new(
            ((self.elapsed / self.interval).floor() % 1048576.0) as f32 + 1.0,
            self.grid[0] as f32,
            self.grid[1] as f32,
        )
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct PictureTint {
    pub(crate) from: [f32; 4],
    pub(crate) to: [f32; 4],
    pub(crate) elapsed: f64,
    pub(crate) seconds: f64,
    pub(crate) ease: crate::script::animation::Easing,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct PictureBlur {
    pub(crate) from: f32,
    pub(crate) to: f32,
    pub(crate) elapsed: f64,
    pub(crate) seconds: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct PictureFade {
    #[serde(default)]
    pub(crate) ease: crate::script::animation::Easing,
    pub(crate) from: f32,
    pub(crate) to: f32,
    pub(crate) elapsed: f64,
    pub(crate) seconds: f64,
    pub(crate) remove: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct PictureMotion {
    #[serde(default)]
    pub(crate) oscillation: Option<PictureOscillation>,
    pub(crate) from: PicturePose,
    pub(crate) to: PicturePose,
    pub(crate) elapsed: f64,
    pub(crate) seconds: f64,
    pub(crate) ease: crate::script::animation::Easing,
    pub(crate) remove: bool,
    #[serde(default)]
    pub(crate) offsets_x: Vec<f32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct PictureOscillation {
    pub(crate) amplitude: [f32; 2],
    pub(crate) period: [f64; 2],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum PictureCommand {
    Pivot {
        id: String,
        pivot: [f32; 2],
    },
    PostProcess {
        id: String,
        parameters: crate::effect::post_process::EffectParameters,
    },
    Blend {
        id: String,
        mode: crate::render::world_sprite::PictureBlendMode,
    },
    Shader {
        id: String,
        effect: Option<crate::effect::catalog::CustomEffectState>,
    },
    StartJitter {
        id: String,
        spec: JitterSpec,
    },
    Oscillate {
        id: String,
        amplitude: [f32; 2],
        period: [f64; 2],
        seconds: f64,
    },
    Noise {
        id: String,
        grid: [u32; 2],
        interval: f64,
    },
    Tint {
        id: String,
        color: [f32; 4],
        seconds: f64,
        ease: crate::script::animation::Easing,
    },
    Blur {
        id: String,
        radius: f32,
        seconds: f64,
    },
    Show {
        #[serde(default)]
        ease: crate::script::animation::Easing,
        view: PictureView,
        dissolve: Option<PictureDissolve>,
        post_process: Option<crate::effect::post_process::EffectParameters>,
        #[serde(default)]
        blend_mode: crate::render::world_sprite::PictureBlendMode,
        #[serde(default)]
        shader: Option<crate::effect::catalog::CustomEffectState>,
        video: Option<PictureVideo>,
        replace: bool,
        screen_space: bool,
        size: Option<[f32; 2]>,
        slice: Option<[f32; 4]>,
        color: Option<[f32; 4]>,
        id: String,
        path: String,
        rect: Option<[f32; 4]>,
        position: [f32; 2],
        #[serde(deserialize_with = "saved_scale::axes")]
        scale: [f32; 2],
        rotation: f32,
        layer: f32,
        seconds: f64,
    },
    Transform {
        id: String,
        position: [Option<f32>; 2],
        #[serde(default, deserialize_with = "saved_scale::optional")]
        scale: Option<[f32; 2]>,
        rotation: Option<f32>,
        seconds: f64,
        ease: crate::script::animation::Easing,
    },
    Hide {
        #[serde(default)]
        ease: crate::script::animation::Easing,
        id: String,
        seconds: f64,
    },
    Exit {
        id: String,
        position: [f32; 2],
        seconds: f64,
        ease: crate::script::animation::Easing,
    },
    AnimateX {
        id: String,
        offsets: Vec<f32>,
        step_seconds: f64,
    },
    Clear,
    StopMotion {
        id: String,
    },
}

impl PictureCommand {
    /// Move only the owned lanes to their last sample. The ordinary picture
    /// tick still gates on readiness, samples easing and removes outgoing layers.
    pub(super) fn finish_timeline(&self, pictures: &mut BTreeMap<String, PictureState>, owns_fade: bool, owns_motion: bool) {
        use PictureCommand::*;
        match self {
            Show { id, .. } | Exit { id, .. } | Hide { id, .. } => {
                if let Some(picture) = pictures.get_mut(id) {
                    if owns_fade && let Some(fade) = &mut picture.fade { fade.elapsed = fade.seconds; }
                    if owns_motion && let Some(motion) = &mut picture.motion { motion.elapsed = motion.seconds; }
                }
            }
            Transform { id, .. } | AnimateX { id, .. } | Oscillate { id, .. } => {
                if let Some(motion) = pictures.get_mut(id).and_then(|p| p.motion.as_mut()) { motion.elapsed = motion.seconds; }
            }
            Tint { id, .. } => {
                if let Some(tint) = pictures.get_mut(id).and_then(|p| p.tint_tween.as_mut()) { tint.elapsed = tint.seconds; }
            }
            Blur { id, .. } => {
                if let Some(blur) = pictures.get_mut(id).and_then(|p| p.blur_tween.as_mut()) { blur.elapsed = blur.seconds; }
            }
            Clear | Pivot { .. } | StopMotion { .. } | StartJitter { .. } | Noise { .. } | PostProcess { .. } | Blend { .. } | Shader { .. } => (),
        }
    }
}

#[derive(Component)]
pub(crate) struct PictureEntity(pub(crate) String);

#[derive(Component)]
pub(crate) struct PreviousPicture(usize);

// HSON/BHSON saves used one number for scale, including in pending commands
// and motion endpoints. Decode that as a uniform pair without buffering arrays.
mod saved_scale {
    use serde::{Deserialize, Deserializer, de::{SeqAccess, Visitor, value::SeqAccessDeserializer}};

    pub(super) fn axes<'de, D: Deserializer<'de>>(d: D) -> Result<[f32; 2], D::Error> {
        struct Axes;
        impl<'de> Visitor<'de> for Axes {
            type Value = [f32; 2];
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a scale or a pair of axis scales")
            }
            fn visit_i64<E>(self, n: i64) -> Result<Self::Value, E> { Ok([n as f32; 2]) }
            fn visit_u64<E>(self, n: u64) -> Result<Self::Value, E> { Ok([n as f32; 2]) }
            fn visit_f64<E>(self, n: f64) -> Result<Self::Value, E> { Ok([n as f32; 2]) }
            fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Self::Value, A::Error> {
                Deserialize::deserialize(SeqAccessDeserializer::new(seq))
            }
        }
        d.deserialize_any(Axes)
    }

    pub(super) fn optional<'de, D: Deserializer<'de>>(d: D) -> Result<Option<[f32; 2]>, D::Error> {
        #[derive(Deserialize)]
        #[serde(transparent)]
        struct Scale(#[serde(deserialize_with = "axes")] [f32; 2]);
        Ok(Option::<Scale>::deserialize(d)?.map(|s| s.0))
    }
}

// Keep the positional wire layout of existing motion snapshots.
#[derive(Serialize, Deserialize)]
struct SavedPose(f32, f32, #[serde(deserialize_with = "saved_scale::axes")] [f32; 2], f32, f32);

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(from = "SavedPose", into = "SavedPose")]
pub(crate) struct PicturePose {
    pub(crate) position: [f32; 2],
    pub(crate) scale: [f32; 2],
    pub(crate) rotation: f32,
    pub(crate) alpha: f32,
}

impl From<SavedPose> for PicturePose {
    fn from(SavedPose(x, y, scale, rotation, alpha): SavedPose) -> Self {
        Self { position: [x, y], scale, rotation, alpha }
    }
}

impl From<PicturePose> for SavedPose {
    fn from(p: PicturePose) -> Self {
        Self(p.position[0], p.position[1], p.scale, p.rotation, p.alpha)
    }
}

impl From<&PictureState> for PicturePose {
    fn from(p: &PictureState) -> Self {
        Self { position: p.position, scale: p.scale, rotation: p.rotation, alpha: p.alpha }
    }
}

fn center_pivot() -> [f32; 2] {
    [0.5; 2]
}

pub(super) fn load_dissolve_image(assets: &AssetServer, path: &str) -> Handle<Image> {
    assets.load_builder()
        .with_settings(|settings: &mut bevy::image::ImageLoaderSettings| {
            settings.is_srgb = false;
            settings.asset_usage = bevy::asset::RenderAssetUsages::RENDER_WORLD;
        })
        .load(path.to_owned())
}

fn picture_dissolve_mask(
    picture: &PictureState,
    assets: &AssetServer,
    canvas_size: Vec2,
) -> Option<crate::render::world_sprite::DissolveMask> {
    picture
        .dissolve
        .as_ref()
        .map(|dissolve| crate::render::world_sprite::DissolveMask {
            image: load_dissolve_image(assets, &dissolve.path),
            path: dissolve.path.clone(),
            softness: dissolve.softness,
            canvas_size,
            reversed: false,
        })
}

pub(crate) fn apply_picture_command_with_clips(
    pictures: &mut BTreeMap<String, PictureState>,
    clips: &mut super::clipping::ClipState,
    command: PictureCommand,
) -> Result<(), String> {
    enum ClipSync {
        None,
        Attach(String),
        DetachIfAbsent(String),
        ClearAll,
    }
    let clip_sync = match &command {
        PictureCommand::Show { id, .. } => ClipSync::Attach(id.clone()),
        PictureCommand::Hide { id, .. } | PictureCommand::Exit { id, .. } => {
            ClipSync::DetachIfAbsent(id.clone())
        }
        PictureCommand::Clear => ClipSync::ClearAll,
        _ => ClipSync::None,
    };
    apply_picture_command(pictures, command)?;
    match clip_sync {
        ClipSync::None => {}
        ClipSync::Attach(id) => {
            let clip = clips.picture_region(&id).cloned();
            if let Some(picture) = pictures.get_mut(&id) {
                picture.resolved_clip = clip;
            }
        }
        ClipSync::DetachIfAbsent(id) => {
            if !pictures.contains_key(&id) {
                clips.detach_picture(&id);
            }
        }
        ClipSync::ClearAll => clips.clear_pictures(),
    }
    Ok(())
}

pub(crate) fn apply_picture_command(
    pictures: &mut BTreeMap<String, PictureState>,
    command: PictureCommand,
) -> Result<(), String> {
    let unsupported = match &command {
        PictureCommand::Show {
            video: Some(_),
            dissolve,
            post_process,
            slice,
            rect,
            color,
            ..
        } => {
            slice.is_some()
                || dissolve.is_some()
                || rect.is_some()
                || post_process.is_some_and(|p| p.is_enabled())
                || color.is_some_and(|c| c[..3] != [1.0; 3])
        }
        PictureCommand::Blur { id, .. }
        | PictureCommand::Noise { id, .. }
        | PictureCommand::PostProcess { id, .. }
        | PictureCommand::Blend { id, .. }
        | PictureCommand::Shader { id, .. } => {
            pictures.get(id).is_some_and(|p| p.video.is_some())
        }
        PictureCommand::Tint { id, color, .. } => {
            pictures.get(id).is_some_and(|p| p.video.is_some()) && color[..3] != [1.0; 3]
        }
        _ => false,
    };
    if unsupported {
        return Err("video pictures currently support opacity, pose and transitions, but not RGB tint, blur, noise or atlas slicing".into());
    }
    match command {
        PictureCommand::Pivot { id, pivot } => {
            if !pivot
                .iter()
                .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
            {
                return Err("picture pivot must be finite and within 0..1".into());
            }
            let picture = pictures
                .get_mut(&id)
                .ok_or_else(|| format!("picture `{id}` is not shown"))?;
            picture.pivot = pivot;
        }
        PictureCommand::Noise { id, grid, interval } => {
            if grid.iter().any(|size| *size == 0 || *size > 16384)
                || !interval.is_finite()
                || interval <= 0.0
            {
                return Err(
                    "noise requires a positive interval and grid dimensions in 1..=16384".into(),
                );
            }
            let picture = pictures
                .get_mut(&id)
                .ok_or_else(|| format!("picture `{id}` is not shown"))?;
            picture.noise = Some(PictureNoise {
                grid,
                interval,
                elapsed: 0.0,
            });
        }
        PictureCommand::StartJitter { id, spec } => {
            let picture = pictures.get_mut(&id)
                .ok_or_else(|| format!("picture `{id}` is not shown"))?;
            JitterState::install(&mut picture.jitter, spec, JitterState::owner_seed(b'P', &id));
            for outgoing in &mut picture.previous {
                outgoing.jitter = picture.jitter;
            }
        }
        PictureCommand::StopMotion { id } => {
            if let Some(picture) = pictures.get_mut(&id) {
                // State already contains the displayed interpolation sample.
                // Do not snap to the destination or cancel independent fades.
                picture.motion = None;
                picture.jitter = None;
                for outgoing in &mut picture.previous {
                    outgoing.jitter = None;
                }
            }
        }
        PictureCommand::Tint {
            id,
            color,
            seconds,
            ease,
        } => {
            if !color
                .iter()
                .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
                || !seconds.is_finite()
                || seconds < 0.0
            {
                return Err("invalid picture tint or duration".into());
            }
            let picture = pictures
                .get_mut(&id)
                .ok_or_else(|| format!("picture `{id}` is not shown"))?;
            picture.tint_tween = (seconds > 0.0).then_some(PictureTint {
                from: picture.tint,
                to: color,
                elapsed: 0.0,
                seconds,
                ease,
            });
            if seconds == 0.0 {
                picture.tint = color;
            }
        }
        PictureCommand::PostProcess { id, parameters } => {
            parameters.validate().map_err(str::to_owned)?;
            let picture = pictures
                .get_mut(&id)
                .ok_or_else(|| format!("picture `{id}` is not shown"))?;
            picture.post_process = parameters;
            picture.blur_tween = None;
        }
        PictureCommand::Blend { id, mode } => {
            let picture = pictures
                .get_mut(&id)
                .ok_or_else(|| format!("picture `{id}` is not shown"))?;
            picture.blend_mode = mode;
        }
        PictureCommand::Shader { id, effect } => {
            if let Some(effect) = &effect {
                effect.validate().map_err(str::to_owned)?;
            }
            let picture = pictures
                .get_mut(&id)
                .ok_or_else(|| format!("picture `{id}` is not shown"))?;
            picture.shader = effect;
        }
        PictureCommand::Blur {
            id,
            radius,
            seconds,
        } => {
            if !radius.is_finite()
                || !(0.0..=128.0).contains(&radius)
                || !seconds.is_finite()
                || seconds < 0.0
            {
                return Err("invalid picture blur radius or duration".into());
            }
            let picture = pictures
                .get_mut(&id)
                .ok_or_else(|| format!("picture `{id}` is not shown"))?;
            picture.blur_tween = (seconds > 0.0).then_some(PictureBlur {
                from: picture.post_process.blur_radius,
                to: radius,
                elapsed: 0.0,
                seconds,
            });
            if seconds == 0.0 {
                picture.post_process.blur_radius = radius;
            }
        }
        PictureCommand::Clear => pictures.clear(),
        PictureCommand::Show {
            ease,
            dissolve,
            video,
            post_process,
            blend_mode,
            shader,
            replace,
            view,
            screen_space,
            size,
            slice,
            color,
            id,
            path,
            rect,
            position,
            scale,
            rotation,
            layer,
            seconds,
        } => {
            // Only an update to the same visible image may interpolate its pose.
            let previous = pictures
                .get(&id)
                .map(|old| {
                    let same_source = old.path == path && old.rect == rect && old.video == video;
                    // Snapping this source to its final pose completes the transition.
                    // A hide in the same frame must not inherit a stationary backing.
                    if seconds == 0.0 && same_source {
                        return Vec::new();
                    }
                    // Translucent foreground images cross-fade their outgoing
                    // layers; opaque backdrops keep the old image solid beneath
                    // the entrance so the composition never dips to black.
                    let fade_outgoing = seconds > 0.0
                        && !holds_solid_backing(old, view, video.is_some());
                    let outgoing_fade = |alpha: f32| PictureFade {
                        ease,
                        from: alpha,
                        to: 0.0,
                        elapsed: 0.0,
                        seconds,
                        remove: false,
                    };
                    let mut layers = old.previous.clone();
                    if fade_outgoing {
                        // Interrupted outgoing layers keep fading from their
                        // current opacity; spent or never-visible ones retire.
                        // Video backings are keyed by index, so keep them stable.
                        if layers.iter().all(|layer| layer.video.is_none()) {
                            layers.retain(|layer| layer.alpha > 0.0);
                        }
                        for layer in &mut layers {
                            if !layer.fade.as_ref().is_some_and(|fade| fade.to == 0.0 && !fade.remove) {
                                layer.fade = Some(outgoing_fade(layer.alpha));
                            }
                        }
                    }
                    if (replace || !same_source)
                        && old.alpha > 0.0
                    {
                        let mut outgoing = old.clone();
                        outgoing.previous.clear();
                        if let Some(motion) = outgoing.motion.as_mut() {
                            // The replacement owns retirement; an interrupted
                            // exit must not remove its backing mid-crossfade.
                            motion.remove = false;
                        }
                        outgoing.fade = fade_outgoing.then(|| outgoing_fade(old.alpha));
                        outgoing.tint_tween = None;
                        outgoing.blur_tween = None;
                        layers.push(outgoing);
                    }
                    layers
                })
                .unwrap_or_default();
            let mut blur = pictures
                .get(&id)
                .map(|p| (p.post_process, p.blur_tween.clone()))
                .unwrap_or_default();
            if let Some(parameters) = post_process {
                parameters.validate().map_err(str::to_owned)?;
                blur = (parameters, None);
            }
            if let Some(effect) = &shader {
                effect.validate().map_err(str::to_owned)?;
            }
            let (tint, tint_tween) = color.map(|color| (color, None)).unwrap_or_else(|| {
                pictures
                    .get(&id)
                    .map(|p| (p.tint, p.tint_tween.clone()))
                    .unwrap_or(([1.0; 4], None))
            });
            // Replacement images and a new show during hide own a fresh entrance.
            let old = pictures
                .get(&id)
                .filter(|picture| {
                    !replace
                        && picture.path == path
                        && picture.video == video
                        && picture.rect == rect
                        && !picture.fade.as_ref().is_some_and(|fade| fade.remove)
                })
                .map(PicturePose::from);
            let target = PicturePose { position, scale, rotation, alpha: 1.0 };
            let start = old.unwrap_or(PicturePose { alpha: 0.0, ..target });
            let motion = (seconds > 0.0).then_some(PictureMotion {
                oscillation: None,
                from: start,
                to: target,
                elapsed: 0.0,
                seconds,
                ease,
                remove: false,
                offsets_x: Vec::new(),
            });
            let initial = if motion.is_some() { start } else { target };
            let fade = (seconds > 0.0).then_some(PictureFade {
                ease,
                from: start.alpha,
                to: 1.0,
                elapsed: 0.0,
                seconds,
                remove: false,
            });
            let pivot = pictures
                .get(&id)
                .map_or(center_pivot(), |picture| picture.pivot);
            let jitter = pictures.get(&id).and_then(|p| p.jitter);
            pictures.insert(
                id.clone(),
                PictureState {
                    view,
                    dissolve,
                    video,
                    resolved_clip: None,
                    screen_space,
                    previous,
                    size,
                    slice,
                    tint,
                    tint_tween,
                    post_process: blur.0,
                    blend_mode,
                    shader,
                    noise: None,
                    blur_tween: blur.1,
                    id,
                    path,
                    rect,
                    position: initial.position,
                    pivot,
                    scale: initial.scale,
                    rotation: initial.rotation,
                    layer,
                    alpha: initial.alpha,
                    motion,
                    jitter,
                    fade,
                },
            );
        }
        PictureCommand::Transform {
            id,
            position,
            scale,
            rotation,
            seconds,
            ease,
        } => {
            let picture = pictures
                .get_mut(&id)
                .ok_or_else(|| format!("picture `{id}` is not visible"))?;
            let from = PicturePose::from(&*picture);
            let to = PicturePose {
                position: std::array::from_fn(|i| position[i].unwrap_or(from.position[i])),
                scale: scale.unwrap_or(from.scale),
                rotation: rotation.unwrap_or(from.rotation),
                ..from
            };
            if seconds == 0.0 {
                picture.position = to.position;
                picture.scale = to.scale;
                picture.rotation = to.rotation;
                picture.motion = None;
            } else {
                picture.motion = Some(PictureMotion {
                    oscillation: None,
                    from,
                    to,
                    elapsed: 0.0,
                    seconds,
                    ease,
                    remove: false,
                    offsets_x: Vec::new(),
                });
            }
        }
        PictureCommand::Exit {
            id,
            position,
            seconds,
            ease,
        } => {
            if seconds <= 0.0 {
                pictures.remove(&id);
            } else if let Some(picture) = pictures.get_mut(&id) {
                let from = PicturePose::from(&*picture);
                let to = PicturePose { position, ..from };
                picture.motion = Some(PictureMotion {
                    oscillation: None,
                    from,
                    to,
                    elapsed: 0.0,
                    seconds,
                    ease,
                    remove: false,
                    offsets_x: Vec::new(),
                });
                picture.fade = Some(PictureFade {
                    ease,
                    from: picture.alpha,
                    to: 0.0,
                    elapsed: 0.0,
                    seconds,
                    remove: true,
                });
            }
        }
        PictureCommand::Hide { id, seconds, ease } => {
            if seconds <= 0.0 {
                pictures.remove(&id);
            } else if let Some(picture) = pictures.get_mut(&id) {
                // A fade-out is independent of placement: a moving background
                // keeps moving until it is fully hidden. A finite shake is an
                // effect, not a trajectory, and still stops at the cut.
                if picture.motion.as_ref().is_some_and(|motion| {
                    motion.oscillation.is_some() || !motion.offsets_x.is_empty()
                }) {
                    picture.motion = None;
                } else if let Some(motion) = picture.motion.as_mut() {
                    motion.remove = false;
                }
                picture.fade = Some(PictureFade {
                    ease,
                    from: picture.alpha,
                    to: 0.0,
                    elapsed: 0.0,
                    seconds,
                    remove: true,
                });
            }
        }
        PictureCommand::Oscillate {
            id,
            amplitude,
            period,
            seconds,
        } => {
            let picture = pictures
                .get_mut(&id)
                .ok_or_else(|| format!("picture `{id}` is not visible"))?;
            let from = PicturePose::from(&*picture);
            picture.motion = (seconds > 0.0).then_some(PictureMotion {
                oscillation: Some(PictureOscillation { amplitude, period }),
                from,
                to: from,
                elapsed: 0.0,
                seconds,
                ease: "linear".into(),
                remove: false,
                offsets_x: Vec::new(),
            });
        }
        PictureCommand::AnimateX {
            id,
            offsets,
            step_seconds,
        } => {
            let picture = pictures
                .get_mut(&id)
                .ok_or_else(|| format!("picture `{id}` is not visible"))?;
            let from = PicturePose::from(&*picture);
            let mut to = from;
            to.position[0] += offsets.last().copied().unwrap_or(0.0);
            if step_seconds == 0.0 || offsets.is_empty() {
                picture.position = to.position;
                picture.motion = None;
                return Ok(());
            }
            picture.motion = Some(PictureMotion {
                oscillation: None,
                from,
                to,
                elapsed: 0.0,
                seconds: step_seconds * offsets.len() as f64,
                ease: "linear".into(),
                remove: false,
                offsets_x: offsets,
            });
        }
    }
    Ok(())
}

pub(crate) fn sync_pictures(
    mut videos: super::video_pictures::VideoPictures,
    mut redraw: crate::redraw::Redraw,
    mut commands: Commands,
    time: crate::scene::playback::StoryTime,
    settings: Option<Res<crate::UserSettings>>,
    canvas: crate::display::SceneCanvas,
    views: Option<Res<crate::render::camera::CameraState>>,
    assets: Res<AssetServer>,
    images: Res<Assets<Image>>,
    mut effect_catalog: Option<ResMut<crate::effect::catalog::EffectCatalog>>,
    mut shaders: Option<ResMut<Assets<Shader>>>,
    cameras: Query<
        (&Transform, &Projection),
        (
            With<crate::render::camera::WorldCamera3d>,
            Without<PictureEntity>,
            Without<super::video_pictures::VideoPicture>,
        ),
    >,
    mut shared: ResMut<SceneSharedState>,
    mut entities: Query<(
        Entity,
        &PictureEntity,
        Option<&PreviousPicture>,
        &mut WorldSprite,
        &mut Transform,
    )>,
) {
    let background_view = views
        .as_ref()
        .map(|views| views.view(crate::script::story::CameraEffectScope::Background));
    let pictures = &shared.0.pictures;
    let clips = &shared.0.clips;
    // Keep the first visible frame at the start of its animation: loading a
    // large picture must not consume the entire entrance before it is ready.
    let mut ready: HashSet<_> = entities
        .iter()
        .filter_map(|(_, marker, previous, sprite, _)| {
            if previous.is_some() {
                return None;
            }
            let image = sprite.image.as_ref()?;
            let picture = pictures.get(&marker.0)?;
            (images.contains(image.id())
                && picture.dissolve.as_ref().is_none_or(|dissolve| {
                    sprite.dissolve.as_ref().is_some_and(|mask| {
                        mask.path == dissolve.path && images.contains(mask.image.id())
                    })
                })
                && clips.picture_mask(&marker.0).is_none_or(|path| {
                    sprite.clip_mask.as_ref().is_some_and(|mask| {
                        images.contains(mask.id())
                            && mask.path().is_some_and(|p| p.to_string() == path)
                    })
                })
                && sprite.rect == picture.rect
                && image
                    .path()
                    .is_some_and(|path| path.to_string() == picture.path))
            .then(|| marker.0.clone())
        })
        .collect();
    ready.extend(videos.ready(pictures));
    // A scene's pending entrances must start on the same renderable frame.
    // Otherwise a small backing image fades in before its large foreground
    // image has loaded, briefly exposing the wrong composition. Already
    // running animations keep their own clocks.
    let entrances_pending = pictures.iter().any(|(id, picture)| {
        picture.fade.as_ref().is_some_and(|fade| {
            !fade.remove
                && fade.elapsed == 0.0
                && !ready.contains(id)
                && !assets
                    .get_path_id(picture.path.clone())
                    .and_then(|id| assets.get_load_state(id))
                    .is_some_and(|state| state.is_failed())
        })
    });
    let needs_write = pictures.iter().any(|(id, picture)| {
        picture.resolved_clip.as_ref() != clips.picture_region(id)
            || picture.fade.is_some() || picture.motion.is_some()
            || picture.tint_tween.is_some() || picture.blur_tween.is_some()
            || picture.noise.is_some() || picture.jitter.is_some()
            || picture.shader.is_some() || !picture.previous.is_empty()
    });
    for (id, picture) in pictures {
        if picture.fade.is_some()
            || picture.motion.is_some()
            || picture.tint_tween.is_some()
            || picture.blur_tween.is_some()
            || picture.noise.is_some()
            || picture.jitter.is_some()
            || picture.shader.is_some()
            || !ready.contains(id)
        {
            redraw.request();
        }
    }
    // Stable presentation must not detach an otherwise immutable checkpoint.
    if needs_write {
        let crate::state::SceneSnapshotData { pictures, clips, .. } = &mut *shared.0;
        let suppress = settings.as_ref().is_some_and(|s| !s.screen_effects);
        let delta = if suppress { f32::MAX } else { time.delta_secs() };
        let scene_delta = time.scene_delta();
        for (id, picture) in pictures.iter_mut() {
            if suppress {
                picture.jitter = None;
                picture.noise = None;
                for old in &mut picture.previous { old.jitter = None; old.noise = None; }
            } else { picture.advance_jitter(scene_delta); }
            if picture.resolved_clip.as_ref() != clips.picture_region(id) {
                picture.resolved_clip = clips.picture_region(id).cloned();
            }
        }
        pictures.retain(|id, picture| {
            let keep = tick_ready_picture(
                picture, ready.contains(id), entrances_pending, delta,
            );
            if !keep {
                clips.detach_picture(id);
            }
            keep
        });
    }
    let spatial_stage = shared.0.spatial_stage.is_some();
    let pictures = &shared.0.pictures;
    let render_pictures: BTreeMap<_, _> = pictures
        .iter()
        .flat_map(|(id, picture)| {
            std::iter::once(((id.clone(), None), picture)).chain(
                picture
                    .previous
                    .iter()
                    .enumerate()
                    .map(move |(i, p)| ((id.clone(), Some(i)), p)),
            )
        })
        .collect();
    let mut existing = HashSet::new();
    for (entity, marker, previous, mut sprite, mut transform) in &mut entities {
        // Preserve the already-renderable outgoing entity. Swapping its image
        // and spawning a replacement backing quad creates a preparation gap
        // in which neither image may be renderable.
        let source = sprite
            .image
            .as_ref()
            .and_then(|image| image.path())
            .map(|path| path.to_string());
        let shows = |old: &PictureState| {
            source.as_deref() == Some(old.path.as_str()) && old.rect == sprite.rect
        };
        let backing = match previous.map(|p| p.0) {
            // A replacement may retire spent outgoing layers, shifting the
            // indices of the survivors; follow the image, not the slot.
            Some(index) => pictures.get(&marker.0).and_then(|incoming| {
                if incoming.previous.get(index).is_some_and(shows) {
                    Some(index)
                } else {
                    incoming.previous.iter().rposition(shows)
                }
            }),
            None => pictures.get(&marker.0).and_then(|incoming| {
                let path = source.as_deref()?;
                if path == incoming.path && sprite.rect == incoming.rect {
                    return None;
                }
                incoming.previous.iter().rposition(shows)
            }),
        };
        if previous.is_some() && backing.is_none() {
            commands.entity(entity).try_despawn();
            continue;
        }
        if let Some(index) = backing
            && previous.map(|p| p.0) != Some(index)
        {
            commands.entity(entity).try_insert(PreviousPicture(index));
        }
        let key = (marker.0.clone(), backing);
        if existing.contains(&key) {
            // Two quads must never draw the same layer twice.
            commands.entity(entity).try_despawn();
            continue;
        }
        let Some(picture) = render_pictures
            .get(&key)
            .filter(|picture| picture.video.is_none())
        else {
            commands.entity(entity).try_despawn();
            continue;
        };
        existing.insert(key.clone());
        let size = picture.size.map(Vec2::from_array);
        if sprite.pivot != Vec2::from_array(picture.pivot) {
            sprite.pivot = Vec2::from_array(picture.pivot);
        }
        if sprite.custom_size != size {
            sprite.custom_size = size;
        }
        if sprite.slice != picture.slice {
            sprite.slice = picture.slice;
        }
        let clip = picture
            .resolved_clip
            .as_ref()
            .and_then(|region| region.rect().ok());
        if sprite.clip != clip {
            sprite.clip = clip;
        }
        let mask = picture
            .resolved_clip
            .as_ref()
            .and_then(|region| region.mask.as_deref());
        let current_mask = sprite
            .clip_mask
            .as_ref()
            .and_then(|h| h.path())
            .map(ToString::to_string);
        if (sprite.clip_mask.is_some() != mask.is_some()) || current_mask.as_deref() != mask {
            sprite.clip_mask = mask.map(|path| crate::texture::load_static_image(&assets, path));
        }
        if !sprite
            .image
            .as_ref()
            .and_then(|image| image.path())
            .is_some_and(|path| path.to_string() == picture.path)
        {
            sprite.image = Some(crate::texture::load_static_image(
                &assets,
                picture.path.clone(),
            ));
        }
        if sprite.rect != picture.rect {
            sprite.rect = picture.rect;
        }
        if sprite.post_process != picture.post_process {
            sprite.post_process = picture.post_process;
        }
        if sprite.blend_mode != picture.blend_mode {
            sprite.blend_mode = picture.blend_mode;
        }
        let next_shader = picture.shader.as_ref().and_then(|state| {
            let catalog = effect_catalog.as_deref_mut()?;
            let shaders = shaders.as_deref_mut()?;
            catalog.instantiate(state, canvas.size.as_vec2(), shaders)
        });
        if sprite.effect_shader.as_ref().map(|e| (e.shader.source().id(), e.uniform.clone()))
            != next_shader.as_ref().map(|e| (e.shader.source().id(), e.uniform.clone()))
        {
            sprite.effect_shader = next_shader;
        }
        if sprite
            .dissolve
            .as_ref()
            .map(|mask| (mask.path.as_str(), mask.softness, mask.canvas_size))
            != picture
                .dissolve
                .as_ref()
                .map(|mask| (mask.path.as_str(), mask.softness, canvas.render_size().as_vec2()))
        {
            sprite.dissolve =
                picture_dissolve_mask(picture, &assets, canvas.render_size().as_vec2());
        }
        let noise = picture
            .noise
            .as_ref()
            .map_or(Vec3::ZERO, PictureNoise::parameters);
        if sprite.noise != noise {
            sprite.noise = noise;
        }
        let color = picture_color(picture);
        if sprite.color != color {
            sprite.color = color;
        }
        commands.entity(entity).try_insert(picture.view);
        let mut next = viewed_picture_transform(picture, canvas.size.as_vec2(), background_view);
        if let Some(index) = key.1 {
            let incoming = &pictures[&marker.0];
            next.translation.z = incoming.layer - (incoming.previous.len() - index) as f32 * 0.001;
        }
        if picture.screen_space {
            if let Ok((camera, projection)) = cameras.single() {
                next = screen_picture_transform(
                    next,
                    canvas.size.as_vec2(),
                    camera,
                    projection,
                    spatial_stage,
                );
            }
        }
        if *transform != next {
            *transform = next;
        }
    }
    for ((id, previous), picture) in render_pictures
        .iter()
        .filter(|(key, picture)| !existing.contains(*key) && picture.video.is_none())
    {
        let mut sprite = WorldSprite::from_image(crate::texture::load_static_image(
            &assets,
            picture.path.clone(),
        ));
        sprite.custom_size = picture.size.map(Vec2::from_array);
        sprite.pivot = Vec2::from_array(picture.pivot);
        sprite.slice = picture.slice;
        sprite.clip = picture
            .resolved_clip
            .as_ref()
            .and_then(|region| region.rect().ok());
        sprite.clip_mask = picture
            .resolved_clip
            .as_ref()
            .and_then(|region| region.mask.as_deref())
            .map(|path| crate::texture::load_static_image(&assets, path));
        sprite.rect = picture.rect;
        sprite.post_process = picture.post_process;
        sprite.blend_mode = picture.blend_mode;
        sprite.effect_shader = picture.shader.as_ref().and_then(|state| {
            let catalog = effect_catalog.as_deref_mut()?;
            let shaders = shaders.as_deref_mut()?;
            catalog.instantiate(state, canvas.size.as_vec2(), shaders)
        });
        sprite.dissolve = picture_dissolve_mask(picture, &assets, canvas.render_size().as_vec2());
        sprite.noise = picture
            .noise
            .as_ref()
            .map_or(Vec3::ZERO, PictureNoise::parameters);
        sprite.color = picture_color(picture);
        let mut transform =
            viewed_picture_transform(picture, canvas.size.as_vec2(), background_view);
        if let Some(index) = previous {
            transform.translation.z =
                pictures[id].layer - (pictures[id].previous.len() - index) as f32 * 0.001;
        }
        if picture.screen_space {
            if let Ok((camera, projection)) = cameras.single() {
                transform = screen_picture_transform(
                    transform,
                    canvas.size.as_vec2(),
                    camera,
                    projection,
                    spatial_stage,
                );
            }
        }
        let mut entity = commands.spawn((
            PictureEntity(id.clone()),
            picture.view,
            BackgroundLayer {
                path: picture.path.clone(),
            },
            sprite,
            transform,
        ));
        if let Some(index) = previous {
            entity.insert(PreviousPicture(*index));
        }
    }
    videos.sync(
        &mut commands,
        &assets,
        pictures,
        &render_pictures,
        canvas.size.as_vec2(),
        cameras.single().ok(),
        background_view,
        spatial_stage,
    );
}

fn picture_color(picture: &PictureState) -> Color {
    let [r, g, b, a] = picture.tint;
    Color::srgba(r, g, b, a * picture.alpha)
}

impl PictureState {
    fn advance_jitter(&mut self, delta: std::time::Duration) {
        if let Some(jitter) = &mut self.jitter {
            jitter.advance(delta);
            // Outgoing images belong to the same named layer until its crossfade finishes.
            for outgoing in &mut self.previous {
                outgoing.jitter = Some(*jitter);
            }
        }
    }
}

pub(crate) fn tick_ready_picture(
    picture: &mut PictureState,
    ready: bool,
    entrances_pending: bool,
    delta: f32,
) -> bool {
    // Hiding an unloaded image must not retain it or await a failed download.
    let exiting = picture.fade.as_ref().is_some_and(|fade| fade.remove);
    let held = !exiting
        && (!ready
            || (entrances_pending
                && picture
                    .fade
                    .as_ref()
                    .is_some_and(|fade| fade.elapsed == 0.0)));
    // The outgoing image is already renderable, so its trajectory must keep
    // advancing even while the incoming asset is still being prepared. Its
    // cross-fade starts with the entrance so the slot never shows a gap.
    for outgoing in &mut picture.previous {
        let paused = if held { outgoing.fade.take() } else { None };
        tick_picture(outgoing, delta);
        if paused.is_some() {
            outgoing.fade = paused;
        }
    }
    if held {
        return true;
    }
    let keep = tick_picture(picture, delta);
    if picture.fade.is_none() {
        picture.previous.clear();
    }
    keep
}

/// Engine-owned slots that hold full-screen opaque images.
const OPAQUE_PICTURE_SLOTS: [&str; 2] = ["Backgrounds", "Stills"];

/// Opaque backdrops (background view, builtin backdrop slots, movies) keep
/// the outgoing image solid beneath the entrance: fading both layers would
/// expose whatever lies underneath halfway through the transition.
fn holds_solid_backing(old: &PictureState, view: PictureView, video: bool) -> bool {
    old.view == PictureView::Background
        || view == PictureView::Background
        || old.video.is_some()
        || video
        || OPAQUE_PICTURE_SLOTS.contains(&old.id.as_str())
}

fn tick_picture(picture: &mut PictureState, delta: f32) -> bool {
    let delta = f64::from(delta);
    if let Some(noise) = &mut picture.noise {
        noise.elapsed += f64::from(delta);
    }
    if let Some(shader) = &mut picture.shader {
        shader.elapsed += delta as f32;
    }
    if let Some(tint) = &mut picture.tint_tween {
        tint.elapsed = (tint.elapsed + delta).min(tint.seconds);
        picture.tint = std::array::from_fn(|i| {
            tint.from[i]
                + (tint.to[i] - tint.from[i])
                    * tint
                        .ease
                        .sample((tint.elapsed / tint.seconds) as f32)
                        .clamp(0.0, 1.0)
        });
        if tint.elapsed >= tint.seconds {
            picture.tint_tween = None;
        }
    }
    if let Some(blur) = &mut picture.blur_tween {
        blur.elapsed = (blur.elapsed + delta).min(blur.seconds);
        picture.post_process.blur_radius =
            blur.from + (blur.to - blur.from) * (blur.elapsed / blur.seconds) as f32;
        if blur.elapsed >= blur.seconds {
            picture.blur_tween = None;
        }
    }
    if let Some(motion) = &mut picture.motion {
        motion.elapsed = (motion.elapsed + delta).min(motion.seconds);
        let p = (motion.elapsed / motion.seconds).clamp(0.0, 1.0);
        let t = motion.ease.sample(p as f32);
        let from = motion.from;
        let to = motion.to;
        let lerp = |a: f32, b: f32| a + (b - a) * t;
        picture.position = std::array::from_fn(|i| lerp(from.position[i], to.position[i]));
        // Opposite, finite f32 scales may have a difference outside f32.
        // Blend in f64 so crossing through zero doesn't overflow.
        picture.scale = std::array::from_fn(|i| {
            let t = f64::from(t);
            (f64::from(from.scale[i]) * (1.0 - t) + f64::from(to.scale[i]) * t) as f32
        });
        picture.rotation = lerp(from.rotation, to.rotation);
        if !motion.offsets_x.is_empty() {
            let progress = p as f32 * motion.offsets_x.len() as f32;
            let index = (progress.floor() as usize).min(motion.offsets_x.len() - 1);
            let previous = if index == 0 {
                0.0
            } else {
                motion.offsets_x[index - 1]
            };
            picture.position[0] = from.position[0]
                + previous
                + (motion.offsets_x[index] - previous) * (progress - index as f32).min(1.0);
        }
        if let Some(wave) = &motion.oscillation {
            // Additive displacement never changes the base pose. Completion
            // restores that pose even when the duration is not a whole period.
            if p < 1.0 {
                for axis in 0..2 {
                    picture.position[axis] += wave.amplitude[axis]
                        * (std::f64::consts::TAU * motion.elapsed / wave.period[axis]).sin() as f32;
                }
            }
        }
        if p == 1.0 {
            if motion.remove {
                return false;
            }
            picture.motion = None;
        }
    }
    if let Some(fade) = &mut picture.fade {
        fade.elapsed = (fade.elapsed + delta).min(fade.seconds);
        let progress = (fade.elapsed / fade.seconds) as f32;
        let weight = fade.ease.sample(progress).clamp(0.0, 1.0);
        picture.alpha = fade.from + (fade.to - fade.from) * weight;
        if fade.elapsed >= fade.seconds {
            if fade.remove {
                return false;
            }
            picture.fade = None;
        }
    }
    if picture.fade.is_none() {
        picture.previous.clear();
    }
    true
}

pub(super) fn picture_transform(p: &PictureState, canvas: Vec2) -> Transform {
    let [dx, dy] = p.jitter.as_ref().map_or([0.0; 2], JitterState::sample);
    Transform::from_xyz(
        ((p.position[0] + dx) / 100.0 - 0.5) * canvas.x,
        ((p.position[1] + dy) / 100.0 - 0.5) * canvas.y,
        p.layer,
    )
    .with_scale(Vec3::new(p.scale[0], p.scale[1], 1.0))
    .with_rotation(Quat::from_rotation_z(p.rotation.to_radians()))
}

pub(crate) fn viewed_picture_transform(
    p: &PictureState,
    canvas: Vec2,
    view: Option<&crate::render::camera::CameraView>,
) -> Transform {
    let transform = picture_transform(p, canvas);
    if p.view == PictureView::Background
        && let Some(view) = view
    {
        view.transform_picture(transform)
    } else {
        transform
    }
}

pub(crate) fn screen_picture_transform(
    mut local: Transform,
    canvas: Vec2,
    camera: &Transform,
    projection: &Projection,
    spatial_stage: bool,
) -> Transform {
    // Unproject screen coordinates onto a camera-facing plane. Derive pixel
    // scale from the actual projection, covering both orthographic and perspective.
    let clip = projection.get_clip_from_view();
    // On a 2D orthographic stage, screen-space layers pin X/Y/scale to the
    // viewport (ignoring camera pan/zoom/roll) while preserving their authored
    // world Z so they sort in the shared [0, 30) layer space with world
    // pictures, characters, and scene curtains.
    let world_z = local.translation.z;
    if !spatial_stage
        && let Projection::Orthographic(ortho) = projection
        && (ortho.near..ortho.far).contains(&(camera.translation.z - world_z))
    {
        let pixel_scale = Vec3::new(
            2.0 / (clip.x_axis.x * canvas.x),
            2.0 / (clip.y_axis.y * canvas.y),
            1.0,
        );
        local.translation = Vec3::new(
            local.translation.x * pixel_scale.x,
            local.translation.y * pixel_scale.y,
            0.0,
        );
        local.scale *= pixel_scale;
        let mut world = camera.mul_transform(local);
        world.translation.z = world_z;
        return world;
    }
    // Reverse-Z depth keeps overlays inside either lens's clipping range on 3D
    // spatial stages or perspective cameras. Higher layers remain nearer.
    let depth = match projection {
        Projection::Orthographic(_) => (0.8 + world_z * 0.001).clamp(0.6, 0.95),
        _ => (0.1 + world_z * 0.0001).clamp(0.05, 0.2),
    };
    let distance = -clip.inverse().project_point3(Vec3::new(0.0, 0.0, depth)).z;
    let w = (clip * Vec4::new(0.0, 0.0, -distance, 1.0)).w;
    let pixel_scale = Vec3::new(
        2.0 * w / (clip.x_axis.x * canvas.x),
        2.0 * w / (clip.y_axis.y * canvas.y),
        1.0,
    );
    local.translation = Vec3::new(
        local.translation.x * pixel_scale.x,
        local.translation.y * pixel_scale.y,
        -distance,
    );
    local.scale *= pixel_scale;
    camera.mul_transform(local)
}

#[cfg(test)]
mod screen_space_tests;

#[cfg(test)]
mod tests {
    #[test]
    fn picture_dissolve_survives_state_roundtrip_and_preserves_fade_progress() {
        use super::*;
        let mut pictures = BTreeMap::new();
        apply_picture_command(
            &mut pictures,
            PictureCommand::Show {
                ease: crate::script::animation::Easing::EaseInQuad,
                dissolve: Some(PictureDissolve {
                    path: "rule/door.png".into(),
                    softness: 0.25,
                }),
                post_process: None,
                blend_mode: Default::default(),
                shader: None,
                video: None,
                replace: false,
                screen_space: false,
                view: crate::scene::pictures::PictureView::Scene,
                size: None,
                slice: None,
                color: None,
                id: "wipe".into(),
                path: "image/room.png".into(),
                rect: None,
                position: [50.0, 50.0],
                scale: [1.0; 2],
                rotation: 0.0,
                layer: 29.0,
                seconds: 1.0,
            },
        )
        .expect("show masked picture");
        tick_picture(pictures.get_mut("wipe").expect("picture"), 0.4);
        let saved = hiraku_script::hson::to_vec(&pictures).expect("save pictures");
        let mut restored: BTreeMap<String, PictureState> =
            hiraku_script::hson::from_slice(&saved).expect("restore pictures");
        assert_eq!(
            restored["wipe"].dissolve.as_ref().expect("mask").path,
            "rule/door.png"
        );
        assert!((restored["wipe"].alpha - 0.16).abs() < 0.001);
        tick_picture(restored.get_mut("wipe").unwrap(), 0.4);
        assert!((restored["wipe"].alpha - 0.64).abs() < 0.001);
    }

    use super::*;

    #[test]
    fn unloaded_exit_does_not_wait_for_other_entrances() {
        let mut pictures = shown();
        apply_picture_command(
            &mut pictures,
            PictureCommand::Hide {
                ease: Default::default(),
                id: "room".into(),
                seconds: 0.1,
            },
        )
        .expect("hide picture");
        assert!(!tick_ready_picture(
            pictures.get_mut("room").expect("picture"),
            false,
            true,
            1.0
        ));
    }

    #[test]
    fn smoothstep_motion_restores_without_changing_its_curve() {
        let mut pictures = shown();
        let origin = pictures["room"].position;
        apply_picture_command(
            &mut pictures,
            PictureCommand::Transform {
                id: "room".into(),
                position: [origin[0], origin[1] + 8.0].map(Some),
                scale: None,
                rotation: None,
                seconds: 1.0,
                ease: "smoothStep".into(),
            },
        )
        .expect("move");
        let picture = pictures.get_mut("room").expect("picture");
        tick_picture(picture, 0.25);
        assert!((picture.position[1] - origin[1] - 1.25).abs() < 0.001);
        let bytes = hiraku_script::hson::to_vec(picture).expect("serialize motion");
        let mut restored: PictureState =
            hiraku_script::hson::from_slice(&bytes).expect("restore motion");
        tick_picture(picture, 0.75);
        tick_picture(&mut restored, 0.75);
        assert_eq!(picture, &restored);
        assert_eq!(restored.position, [origin[0], origin[1] + 8.0]);
    }

    fn shown() -> BTreeMap<String, PictureState> {
        let mut pictures = BTreeMap::new();
        apply_picture_command(
            &mut pictures,
            PictureCommand::Show {
                ease: Default::default(),
                id: "room".into(),
                dissolve: None,
                video: None,
                post_process: None,
                blend_mode: Default::default(),
                shader: None,
                replace: false,
                screen_space: false,
                view: crate::scene::pictures::PictureView::Scene,
                path: "background/room".into(),
                size: None,
                slice: None,
                color: None,
                rect: None,
                position: [80.0, -35.0],
                scale: [3.0; 2],
                rotation: -10.0,
                layer: 5.0,
                seconds: 0.3,
            },
        )
        .expect("valid picture");
        pictures
    }

    #[test]
    fn movement_does_not_restore_alpha_after_fade_finishes() {
        let mut pictures = shown();
        apply_picture_command(
            &mut pictures,
            PictureCommand::Transform {
                id: "room".into(),
                position: [60.0, -20.0].map(Some),
                scale: None,
                rotation: None,
                seconds: 1.0,
                ease: "linear".into(),
            },
        )
        .expect("move");
        let picture = pictures.get_mut("room").expect("picture");
        assert!(tick_picture(picture, 0.3));
        assert_eq!(picture.alpha, 1.0);
        assert!(tick_picture(picture, 0.2));
        assert_eq!(picture.alpha, 1.0);
        assert_eq!(picture.position, [70.0, -27.5]);
    }

    #[test]
    fn replacing_the_same_image_freezes_old_pose_during_crossfade() {
        let mut pictures = shown();
        tick_picture(pictures.get_mut("room").expect("old picture"), 0.3);
        let path = pictures["room"].path.clone();
        apply_picture_command(
            &mut pictures,
            PictureCommand::Show {
                ease: Default::default(),
                id: "room".into(),
                dissolve: None,
                video: None,
                post_process: None,
                blend_mode: Default::default(),
                shader: None,
                replace: true,
                path,
                screen_space: false,
                view: crate::scene::pictures::PictureView::Scene,
                size: None,
                slice: None,
                color: None,
                rect: None,
                position: [70.0, 30.0],
                scale: [1.5; 2],
                rotation: 0.0,
                layer: 5.0,
                seconds: 1.0,
            },
        )
        .expect("same-image replacement starts");
        let picture = &pictures["room"];
        assert_eq!(picture.position, [70.0, 30.0]);
        assert_eq!(picture.alpha, 0.0);
        assert_eq!(picture.previous.len(), 1);
        assert_ne!(picture.previous[0].position, picture.position);
    }

    fn show_command(id: &str, path: &str, seconds: f64, replace: bool) -> PictureCommand {
        PictureCommand::Show {
            ease: Default::default(),
            id: id.into(),
            dissolve: None,
            video: None,
            post_process: None,
            blend_mode: Default::default(),
            shader: None,
            replace,
            screen_space: false,
            view: crate::scene::pictures::PictureView::Scene,
            path: path.into(),
            size: None,
            slice: None,
            color: None,
            rect: None,
            position: [50.0, 50.0],
            scale: [1.0; 2],
            rotation: 0.0,
            layer: 5.0,
            seconds,
        }
    }

    fn mask_region() -> crate::scene::clipping::ClipRegion {
        crate::scene::clipping::ClipRegion {
            mask: Some("masks/window.png".into()),
            center: [10.0, -20.0],
            size: [640.0, 360.0],
            rotation: 0.0,
        }
    }

    #[test]
    fn clear_pictures_detaches_picture_clips_and_keeps_shared_regions_and_actor_clips() {
        use crate::scene::clipping::{ClipCommand, ClipState};

        let mut pictures = BTreeMap::new();
        let mut clips = ClipState::default();
        clips
            .apply(ClipCommand::Define {
                name: "window".into(),
                region: mask_region(),
            })
            .expect("define region");
        clips
            .apply(ClipCommand::Actor {
                id: "alice".into(),
                region: Some("window".into()),
            })
            .expect("clip actor");
        clips
            .apply(ClipCommand::Picture {
                id: "overlay".into(),
                region: Some("window".into()),
            })
            .expect("clip picture");

        apply_picture_command_with_clips(
            &mut pictures,
            &mut clips,
            show_command("overlay", "images/a.png", 0.0, false),
        )
        .expect("show clipped picture");
        assert_eq!(pictures["overlay"].resolved_clip, Some(mask_region()));

        apply_picture_command_with_clips(&mut pictures, &mut clips, PictureCommand::Clear)
            .expect("clear pictures");
        assert!(pictures.is_empty());
        assert_eq!(clips.picture_region("overlay"), None);
        assert_eq!(clips.actor_mask("alice"), Some("masks/window.png"));

        // Reusing the same picture ID must NOT inherit the old mask.
        apply_picture_command_with_clips(
            &mut pictures,
            &mut clips,
            show_command("overlay", "images/b.png", 0.0, false),
        )
        .expect("show reused picture id");
        assert_eq!(pictures["overlay"].resolved_clip, None);

        // Shared region definition itself remains usable for explicit new attachments.
        clips
            .apply(ClipCommand::Picture {
                id: "fresh".into(),
                region: Some("window".into()),
            })
            .expect("region remains defined");
        assert_eq!(clips.picture_mask("fresh"), Some("masks/window.png"));
    }

    #[test]
    fn immediate_hide_and_exit_detach_picture_clips_for_reused_id() {
        use crate::scene::clipping::{ClipCommand, ClipState};

        let mut pictures = BTreeMap::new();
        let mut clips = ClipState::default();
        clips
            .apply(ClipCommand::Define {
                name: "window".into(),
                region: mask_region(),
            })
            .expect("define region");

        apply_picture_command_with_clips(
            &mut pictures,
            &mut clips,
            show_command("overlay", "images/a.png", 0.0, false),
        )
        .expect("show");
        clips
            .apply(ClipCommand::Picture {
                id: "overlay".into(),
                region: Some("window".into()),
            })
            .expect("clip");

        apply_picture_command_with_clips(
            &mut pictures,
            &mut clips,
            PictureCommand::Hide {
                ease: Default::default(),
                id: "overlay".into(),
                seconds: 0.0,
            },
        )
        .expect("immediate hide");
        assert!(!pictures.contains_key("overlay"));
        assert_eq!(clips.picture_region("overlay"), None);

        apply_picture_command_with_clips(
            &mut pictures,
            &mut clips,
            show_command("overlay", "images/b.png", 0.0, false),
        )
        .expect("show after hide");
        assert_eq!(pictures["overlay"].resolved_clip, None);

        // Immediate Exit also detaches the clip.
        clips
            .apply(ClipCommand::Picture {
                id: "overlay".into(),
                region: Some("window".into()),
            })
            .expect("re-clip");
        apply_picture_command_with_clips(
            &mut pictures,
            &mut clips,
            PictureCommand::Exit {
                id: "overlay".into(),
                position: [0.0, 0.0],
                seconds: 0.0,
                ease: Default::default(),
            },
        )
        .expect("immediate exit");
        assert_eq!(clips.picture_region("overlay"), None);

        // Hiding an already-absent picture also clears any dangling pre-attached clip.
        clips
            .apply(ClipCommand::Picture {
                id: "overlay".into(),
                region: Some("window".into()),
            })
            .expect("pre-attach");
        apply_picture_command_with_clips(
            &mut pictures,
            &mut clips,
            PictureCommand::Hide {
                ease: Default::default(),
                id: "overlay".into(),
                seconds: 0.5,
            },
        )
        .expect("hide absent");
        assert_eq!(clips.picture_region("overlay"), None);
    }

    #[test]
    fn pre_attached_clip_and_live_replacement_retain_clip() {
        use crate::scene::clipping::{ClipCommand, ClipState};

        let mut pictures = BTreeMap::new();
        let mut clips = ClipState::default();
        clips
            .apply(ClipCommand::Define {
                name: "window".into(),
                region: mask_region(),
            })
            .expect("define region");
        // Valid pattern: clipPicture before Show.
        clips
            .apply(ClipCommand::Picture {
                id: "overlay".into(),
                region: Some("window".into()),
            })
            .expect("pre-attach clip");

        apply_picture_command_with_clips(
            &mut pictures,
            &mut clips,
            show_command("overlay", "images/a.png", 0.0, false),
        )
        .expect("show");
        assert_eq!(pictures["overlay"].resolved_clip, Some(mask_region()));

        // Replacing texture on an already-visible clipped picture retains the clip.
        apply_picture_command_with_clips(
            &mut pictures,
            &mut clips,
            show_command("overlay", "images/b.png", 0.5, true),
        )
        .expect("replace");
        assert_eq!(pictures["overlay"].resolved_clip, Some(mask_region()));
        assert_eq!(pictures["overlay"].previous.len(), 1);
        assert_eq!(
            pictures["overlay"].previous[0].resolved_clip,
            Some(mask_region())
        );
    }

    fn clip_sync_app() -> App {
        use bevy::asset::AssetPlugin;

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<Mesh>()
            .init_asset::<crate::render::world_sprite::WorldSpriteMaterial>()
            .init_asset::<hiraku_video::VideoAsset>()
            .init_resource::<hiraku_video::VideoPlayer>()
            .init_resource::<Time<crate::scene::clock::SceneClock>>()
            .init_resource::<SceneSharedState>()
            .insert_resource(crate::HirakuCanvas::new(
                Handle::default(),
                UVec2::new(640, 360),
            ))
            .add_systems(
                Update,
                (
                    sync_pictures,
                    crate::render::world_sprite::sync_world_sprites,
                )
                    .chain(),
            );
        app
    }

    #[test]
    fn timed_hide_and_live_unclip_sync_and_detach_picture_clips_cleanly() {
        use crate::render::world_sprite::WorldSpriteMaterial;
        use crate::scene::clipping::ClipCommand;
        use std::time::Duration;

        let mut app = clip_sync_app();
        {
            let mut shared = app.world_mut().resource_mut::<SceneSharedState>();
            let crate::state::SceneSnapshotData { pictures, clips, .. } = &mut *shared.0;
            clips
                .apply(ClipCommand::Define {
                    name: "window".into(),
                    region: mask_region(),
                })
                .expect("define");
            apply_picture_command_with_clips(
                pictures,
                clips,
                show_command("overlay", "images/a.png", 0.0, false),
            )
            .expect("show");
            clips
                .apply(ClipCommand::Picture {
                    id: "overlay".into(),
                    region: Some("window".into()),
                })
                .expect("attach");
        }

        app.update();
        {
            let mut query = app
                .world_mut()
                .query::<(&PictureEntity, &WorldSprite, &MeshMaterial3d<WorldSpriteMaterial>)>();
            let (marker, sprite, material_handle) = query.single(app.world()).expect("live sprite");
            assert_eq!(marker.0, "overlay");
            assert!(sprite.clip.is_some());
            assert!(sprite.clip_mask.is_some());
            let materials = app.world().resource::<Assets<WorldSpriteMaterial>>();
            let material = materials.get(&material_handle.0).expect("material");
            assert!(material.clip_mask.is_some());
            assert_ne!(material.clip_bounds, Vec4::ZERO);
            assert_eq!(material.clip_axes.w, 1.0);
        }

        // Live unclip detaches clip and mask on both WorldSprite and WorldSpriteMaterial.
        app.world_mut()
            .resource_mut::<SceneSharedState>()
            .0
            .clips
            .apply(ClipCommand::Picture {
                id: "overlay".into(),
                region: None,
            })
            .expect("unclip");
        app.update();
        {
            let mut query = app
                .world_mut()
                .query::<(&WorldSprite, &MeshMaterial3d<WorldSpriteMaterial>)>();
            let (sprite, material_handle) = query.single(app.world()).expect("live sprite");
            assert!(sprite.clip.is_none());
            assert!(sprite.clip_mask.is_none());
            let materials = app.world().resource::<Assets<WorldSpriteMaterial>>();
            let material = materials.get(&material_handle.0).expect("material");
            assert!(material.clip_mask.is_none());
            assert_eq!(material.clip_bounds, Vec4::ZERO);
            assert_eq!(material.clip_axes, Vec4::ZERO);
        }

        // Re-clip and issue a timed Hide: clip stays active during fade-out, then detaches on removal.
        {
            let mut shared = app.world_mut().resource_mut::<SceneSharedState>();
            let crate::state::SceneSnapshotData { pictures, clips, .. } = &mut *shared.0;
            clips
                .apply(ClipCommand::Picture {
                    id: "overlay".into(),
                    region: Some("window".into()),
                })
                .expect("re-clip");
            apply_picture_command_with_clips(
                pictures,
                clips,
                PictureCommand::Hide {
                    ease: Default::default(),
                    id: "overlay".into(),
                    seconds: 0.5,
                },
            )
            .expect("timed hide");
        }

        // Mid-fade (0.25s): picture is still present and still clipped.
        app.world_mut()
            .resource_mut::<Time<crate::scene::clock::SceneClock>>()
            .advance_by(Duration::from_millis(250));
        app.update();
        {
            let shared = app.world().resource::<SceneSharedState>();
            assert!(shared.0.pictures.contains_key("overlay"));
            assert_eq!(shared.0.clips.picture_region("overlay"), Some(&mask_region()));
            let mut query = app.world_mut().query::<&WorldSprite>();
            let sprite = query.single(app.world()).expect("fading sprite");
            assert!(sprite.clip.is_some());
            assert!(sprite.clip_mask.is_some());
        }

        // Completion (+0.30s): picture is removed AND clip binding is detached.
        app.world_mut()
            .resource_mut::<Time<crate::scene::clock::SceneClock>>()
            .advance_by(Duration::from_millis(300));
        app.update();
        {
            let shared = app.world().resource::<SceneSharedState>();
            assert!(!shared.0.pictures.contains_key("overlay"));
            assert_eq!(shared.0.clips.picture_region("overlay"), None);
            let mut query = app.world_mut().query::<&PictureEntity>();
            assert_eq!(query.iter(app.world()).count(), 0);
        }

        // Showing a new picture with the same ID must spawn completely unclipped.
        {
            let mut shared = app.world_mut().resource_mut::<SceneSharedState>();
            let crate::state::SceneSnapshotData { pictures, clips, .. } = &mut *shared.0;
            apply_picture_command_with_clips(
                pictures,
                clips,
                show_command("overlay", "images/b.png", 0.0, false),
            )
            .expect("re-show");
            assert_eq!(pictures["overlay"].resolved_clip, None);
        }
        app.update();
        {
            let mut query = app.world_mut().query::<&WorldSprite>();
            let sprite = query.single(app.world()).expect("fresh sprite");
            assert!(sprite.clip.is_none());
            assert!(sprite.clip_mask.is_none());
        }
    }

    #[test]
    fn timed_exit_keeps_clip_during_exit_and_detaches_on_completion() {
        use crate::scene::clipping::ClipCommand;
        use std::time::Duration;

        let mut app = clip_sync_app();
        {
            let mut shared = app.world_mut().resource_mut::<SceneSharedState>();
            let crate::state::SceneSnapshotData { pictures, clips, .. } = &mut *shared.0;
            clips
                .apply(ClipCommand::Define {
                    name: "window".into(),
                    region: mask_region(),
                })
                .expect("define");
            apply_picture_command_with_clips(
                pictures,
                clips,
                show_command("overlay", "images/a.png", 0.0, false),
            )
            .expect("show");
            clips
                .apply(ClipCommand::Picture {
                    id: "overlay".into(),
                    region: Some("window".into()),
                })
                .expect("attach");
            apply_picture_command_with_clips(
                pictures,
                clips,
                PictureCommand::Exit {
                    id: "overlay".into(),
                    position: [120.0, 50.0],
                    seconds: 0.4,
                    ease: Default::default(),
                },
            )
            .expect("timed exit");
        }

        app.world_mut()
            .resource_mut::<Time<crate::scene::clock::SceneClock>>()
            .advance_by(Duration::from_millis(200));
        app.update();
        assert_eq!(
            app.world()
                .resource::<SceneSharedState>()
                .0
                .clips
                .picture_region("overlay"),
            Some(&mask_region())
        );

        app.world_mut()
            .resource_mut::<Time<crate::scene::clock::SceneClock>>()
            .advance_by(Duration::from_millis(250));
        app.update();
        let shared = app.world().resource::<SceneSharedState>();
        assert!(!shared.0.pictures.contains_key("overlay"));
        assert_eq!(shared.0.clips.picture_region("overlay"), None);
    }

    fn viewed(mut command: PictureCommand, scope: PictureView) -> PictureCommand {
        if let PictureCommand::Show { view, .. } = &mut command {
            *view = scope;
        }
        command
    }

    fn settled(id: &str, path: &str, scope: PictureView) -> BTreeMap<String, PictureState> {
        let mut pictures = BTreeMap::new();
        apply_picture_command(&mut pictures, viewed(show_command(id, path, 0.0, false), scope))
            .expect("settled picture");
        assert_eq!(pictures[id].alpha, 1.0);
        pictures
    }

    #[test]
    fn foreground_replacement_cross_fades_outgoing_layer_to_zero() {
        let mut pictures = settled("portrait", "people/smile.png", PictureView::Scene);
        apply_picture_command(&mut pictures, show_command("portrait", "people/frown.png", 1.0, true))
            .expect("replace pose");
        let picture = pictures.get_mut("portrait").expect("portrait");
        assert_eq!(picture.previous.len(), 1);
        assert_eq!(picture.previous[0].alpha, 1.0);
        // The outgoing fade waits for the incoming upload, like the entrance.
        assert!(tick_ready_picture(picture, false, false, 0.5));
        assert_eq!(picture.previous[0].alpha, 1.0);
        assert_eq!(picture.alpha, 0.0);
        let mut last = 1.0;
        for _ in 0..3 {
            assert!(tick_ready_picture(picture, true, false, 0.25));
            let outgoing = picture.previous[0].alpha;
            assert!(outgoing < last && outgoing > 0.0, "{outgoing} after {last}");
            assert!((outgoing + picture.alpha - 1.0).abs() < 1e-5);
            last = outgoing;
        }
        let mut spent = picture.previous[0].clone();
        tick_picture(&mut spent, 0.25);
        assert_eq!(spent.alpha, 0.0);
        assert!(tick_ready_picture(picture, true, false, 0.25));
        assert_eq!(picture.alpha, 1.0);
        assert!(picture.previous.is_empty());
    }

    #[test]
    fn background_replacement_keeps_outgoing_layer_solid() {
        for (id, scope) in [
            ("room", PictureView::Background),
            ("Backgrounds", PictureView::Background),
            ("Stills", PictureView::Scene),
        ] {
            let mut pictures = settled(id, "image/day.png", scope);
            apply_picture_command(
                &mut pictures,
                viewed(show_command(id, "image/night.png", 1.0, true), scope),
            )
            .expect("replace backdrop");
            let picture = pictures.get_mut(id).expect("backdrop");
            for _ in 0..3 {
                assert!(tick_ready_picture(picture, true, false, 0.25));
                assert_eq!(picture.previous.len(), 1, "{id}");
                assert_eq!(picture.previous[0].alpha, 1.0, "{id}");
                assert!(picture.previous[0].fade.is_none(), "{id}");
            }
            assert!(tick_ready_picture(picture, true, false, 0.25));
            assert!(picture.previous.is_empty(), "{id}");
        }
    }

    #[test]
    fn rapid_foreground_replacements_fade_and_prune_outgoing_layers() {
        let mut pictures = settled("portrait", "people/a.png", PictureView::Scene);
        let replace = |pictures: &mut BTreeMap<String, PictureState>, path: &str| {
            apply_picture_command(pictures, show_command("portrait", path, 1.0, true))
                .expect("replace pose");
        };
        let tick = |pictures: &mut BTreeMap<String, PictureState>, delta: f32| {
            assert!(tick_ready_picture(
                pictures.get_mut("portrait").expect("portrait"),
                true,
                false,
                delta,
            ));
        };
        replace(&mut pictures, "people/b.png");
        tick(&mut pictures, 0.5);
        replace(&mut pictures, "people/c.png");
        {
            let layers = &pictures["portrait"].previous;
            assert_eq!(layers.iter().map(|l| l.path.as_str()).collect::<Vec<_>>(), ["people/a.png", "people/b.png"]);
            assert!(layers.iter().all(|l| l.alpha < 1.0 && l.fade.is_some()));
        }
        // `a` finishes its interrupted fade; `b` keeps fading from mid-way.
        tick(&mut pictures, 0.5);
        assert_eq!(pictures["portrait"].previous[0].alpha, 0.0);
        let b = pictures["portrait"].previous[1].alpha;
        assert!(b > 0.0 && b < 0.5, "{b}");
        replace(&mut pictures, "people/d.png");
        // A replacement that never became visible leaves no backing behind.
        replace(&mut pictures, "people/e.png");
        let layers = &pictures["portrait"].previous;
        assert_eq!(layers.iter().map(|l| l.path.as_str()).collect::<Vec<_>>(), ["people/b.png", "people/c.png"]);
        assert!(layers.iter().all(|l| l.alpha > 0.0 && l.alpha < 1.0 && l.fade.is_some()));
        let mut last: Vec<f32> = layers.iter().map(|l| l.alpha).collect();
        for _ in 0..3 {
            tick(&mut pictures, 0.25);
            let now: Vec<f32> = pictures["portrait"].previous.iter().map(|l| l.alpha).collect();
            assert!(now.len() <= 2 && now.iter().zip(&last).all(|(n, l)| n <= l && *n < 1.0));
            last = now;
        }
        tick(&mut pictures, 0.25);
        assert!(pictures["portrait"].previous.is_empty());
        assert_eq!(pictures["portrait"].alpha, 1.0);
    }
}
