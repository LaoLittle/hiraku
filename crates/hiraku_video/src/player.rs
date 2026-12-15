use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    time::Duration,
};

use bevy::{
    asset::{AssetApp, LoadState, RenderAssetUsages},
    audio::{AddAudioSource, AudioPlayer, AudioSink, AudioSinkPlayback, PlaybackSettings},
    camera::visibility::RenderLayers,
    image::Image,
    pbr::MaterialPlugin,
    picking::Pickable,
    prelude::*,
    render::render_resource::{Extent3d, TextureDimension, TextureFormat},
};

use crate::decode::{MediaDecoder, VideoEvent as DecodeEvent};
use crate::upload::{VideoUpload, VideoUploads, install_video_upload};
use crate::{
    VideoAsset, VideoAssetLoader,
    audio::VideoAudio,
    render::{Yuv420Material, load_internal_shader},
};
use hiraku_codec::{
    DecodeSettings, VideoFrame as DecodedFrame, VideoPixels as DecodedPixels, YuvPixelFormat,
};

const VIDEO_Z_INDEX: i32 = 30_000;
mod views;
pub use views::VideoWorldView;
const LAST_FRAME_HOLD: Duration = Duration::from_millis(50);
const AUDIO_SINK_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VideoPlaybackId(pub u64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VideoPlaybackState {
    Loading,
    Playing,
    Paused,
    Finished,
    Skipped,
    Failed(String),
}

#[derive(Message, Clone, Debug, PartialEq, Eq)]
pub enum VideoEvent {
    Started { id: VideoPlaybackId },
    Finished { id: VideoPlaybackId },
    Skipped { id: VideoPlaybackId },
    /// The surface has been released after an explicit stop, including its fade.
    Stopped { id: VideoPlaybackId },
    Failed { id: VideoPlaybackId, error: String },
}

/// Controls native AV1 decoder parallelism.
///
/// Leave either field as `None` to select a conservative value from the
/// process' available parallelism. These settings are ignored by WebCodecs.
#[derive(Clone, Debug, Resource)]
pub struct VideoDecodeSettings {
    pub decoder_threads: Option<u32>,
    pub max_frame_delay: Option<u32>,
}

impl Default for VideoDecodeSettings {
    fn default() -> Self {
        Self {
            decoder_threads: None,
            max_frame_delay: None,
        }
    }
}

impl VideoDecodeSettings {
    pub fn fixed(decoder_threads: u32, max_frame_delay: u32) -> Self {
        Self {
            decoder_threads: Some(decoder_threads.max(1)),
            max_frame_delay: Some(max_frame_delay.max(1)),
        }
    }
}

/// Durable presentation of a completed movie, independent of its completed task.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VideoHeldFrameState {
    pub position: Duration,
    pub exit_remaining: Option<Duration>,
    pub opacity: f32,
}

struct PendingPlayback {
    looping: bool,
    parent: Option<Entity>,
    world_size: Option<Vec2>,
    id: VideoPlaybackId,
    first_frame: Option<crate::VideoFirstFrame>,
    asset: Handle<VideoAsset>,
    z_index: i32,
    fade_out: Duration,
    hold_frame: bool,
    restore: Option<VideoHeldFrameState>,
}

enum PlaybackControl {
    Pause(VideoPlaybackId),
    Resume(VideoPlaybackId),
    Skip(VideoPlaybackId),
    Stop(VideoPlaybackId, Duration),
}

/// Public control surface for the video plugin.
///
/// Story APIs currently only call [`play`](Self::play). Hosts can already use
/// pause/resume/skip, so adding script policies later does not require changing
/// the decoder or asset ABI.
#[derive(Resource, Default)]
pub struct VideoPlayer {
    next_id: u64,
    pending: VecDeque<PendingPlayback>,
    controls: VecDeque<PlaybackControl>,
    frame_pacing: Vec<(VideoPlaybackId, f32)>,
    reparents: Vec<(VideoPlaybackId, Entity)>,
    states: BTreeMap<VideoPlaybackId, VideoPlaybackState>,
    active: Option<VideoPlaybackId>,
    suspended: BTreeSet<VideoPlaybackId>,
    opacity: BTreeMap<VideoPlaybackId, f32>,
    hold_frames: BTreeSet<VideoPlaybackId>,
    held_presentations: BTreeMap<VideoPlaybackId, VideoHeldFrameState>,
}

impl VideoPlayer {
    /// Transfer the owning spatial parent without restarting playback. The old
    /// parent must remain alive until PostUpdate applies the presentation change.
    pub fn reparent_world(&mut self, id: VideoPlaybackId, parent: Entity) -> bool {
        if let Some(pending) = self.pending.iter_mut().find(|p| p.id == id) {
            if pending.world_size.is_none() {
                return false;
            }
            pending.parent = Some(parent);
            return true;
        }
        if !matches!(
            self.states.get(&id),
            Some(
                VideoPlaybackState::Loading
                    | VideoPlaybackState::Playing
                    | VideoPlaybackState::Paused
            )
        ) {
            return false;
        }
        self.reparents.push((id, parent));
        true
    }
    /// Host animation opacity, multiplied with the video's natural exit fade.
    pub fn set_opacity(&mut self, id: VideoPlaybackId, opacity: f32) -> bool {
        if !opacity.is_finite() || !(0.0..=1.0).contains(&opacity) || !self.states.contains_key(&id)
        {
            return false;
        }
        self.opacity.insert(id, opacity);
        true
    }
    pub fn is_suspended(&self, id: VideoPlaybackId) -> bool {
        self.suspended.contains(&id)
    }

    /// Suspend a host-owned playback clock without changing its manual pause
    /// state. This also applies while loading and across loop boundaries.
    /// Releasing suspension never resumes an explicitly paused playback.
    pub fn set_suspended(&mut self, id: VideoPlaybackId, suspended: bool) -> bool {
        if !matches!(
            self.states.get(&id),
            Some(
                VideoPlaybackState::Loading
                    | VideoPlaybackState::Playing
                    | VideoPlaybackState::Paused
                    | VideoPlaybackState::Finished
                    | VideoPlaybackState::Skipped
            )
        ) {
            return false;
        }
        if suspended {
            self.suspended.insert(id);
        } else {
            self.suspended.remove(&id);
        }
        true
    }

    /// Pace a joined one-shot or its stop fade for this update only. Zero
    /// settles on the next presentable frame. Background and paused media do
    /// not inherit a previous frame's story pacing.
    pub fn pace_frame(&mut self, id: VideoPlaybackId, duration_scale: f32) {
        if (0.0..1.0).contains(&duration_scale) {
            self.frame_pacing.push((id, duration_scale));
        }
    }

    pub fn play(&mut self, asset: Handle<VideoAsset>) -> VideoPlaybackId {
        self.play_at_layer(asset, VIDEO_Z_INDEX)
    }

    /// Non-modal fullscreen video, below the host's positive-Z UI layers.
    pub fn play_under_ui(&mut self, asset: Handle<VideoAsset>) -> VideoPlaybackId {
        self.play_at_layer(asset, 0)
    }

    /// Independent playback contained by a host-owned UI node. It does not
    /// replace or queue behind fullscreen movies; controls address its own ID.
    /// Despawning the parent cancels playback and releases its decoder/surfaces.
    pub fn play_in(&mut self, asset: Handle<VideoAsset>, parent: Entity) -> VideoPlaybackId {
        let id = self.play_at_layer(asset, 0);
        self.pending
            .back_mut()
            .expect("new playback is queued")
            .parent = Some(parent);
        id
    }

    /// Render an unlit video quad in the host's world hierarchy. Size is in
    /// world units; position, rotation and scale belong to the parent's Transform.
    pub fn play_world(
        &mut self,
        asset: Handle<VideoAsset>,
        parent: Entity,
        size: Vec2,
    ) -> Result<(VideoPlaybackId, crate::VideoFirstFrame), &'static str> {
        if !size.is_finite() || size.min_element() <= 0.0 {
            return Err("video quad size must be finite and positive");
        }
        let id = self.play_in(asset, parent);
        let pending = self.pending.back_mut().expect("new playback");
        pending.world_size = Some(size);
        let receipt = crate::VideoFirstFrame::default();
        pending.first_frame = Some(receipt.clone());
        Ok((id, receipt))
    }

    /// Configure natural completion before playback starts. The last frame
    /// remains alive until its exit fade completes; skip still cancels at once.
    pub fn set_fade_out(&mut self, id: VideoPlaybackId, duration: Duration) -> bool {
        if let Some(pending) = self.pending.iter_mut().find(|pending| pending.id == id) {
            pending.fade_out = duration;
            true
        } else {
            false
        }
    }

    /// Retain the final visible frame on natural completion or user skip.
    /// Explicit stop releases it, optionally fading the retained surface.
    pub fn set_hold_frame(&mut self, id: VideoPlaybackId, hold: bool) -> bool {
        if let Some(pending) = self.pending.iter_mut().find(|pending| pending.id == id) {
            pending.hold_frame = hold;
            if hold { self.hold_frames.insert(id); } else { self.hold_frames.remove(&id); }
            true
        } else {
            false
        }
    }

    pub fn stop(&mut self, id: VideoPlaybackId, duration: Duration) {
        self.controls.push_back(PlaybackControl::Stop(id, duration));
    }

    /// Cancel loading/restoration too; unlike a fading stop, this needs no frame.
    pub fn cancel(&mut self, id: VideoPlaybackId) {
        self.stop(id, Duration::ZERO);
    }

    pub fn held_frame_state(&self, id: VideoPlaybackId) -> Option<VideoHeldFrameState> {
        self.held_presentations.get(&id).copied()
    }

    /// Reconstruct the exact saved frame without replaying audio or advancing its
    /// exit transition while asynchronous decoding is still in progress.
    pub fn restore_held_frame(&mut self, asset: Handle<VideoAsset>, state: VideoHeldFrameState) -> Result<VideoPlaybackId, &'static str> {
        if !state.opacity.is_finite() || !(0.0..=1.0).contains(&state.opacity) {
            return Err("restored movie opacity must be finite and within 0..1");
        }
        let id = self.play(asset);
        let pending = self.pending.back_mut().expect("new restored playback");
        pending.hold_frame = true;
        pending.restore = Some(state);
        self.hold_frames.insert(id);
        self.held_presentations.insert(id, state);
        Ok(id)
    }

    /// Configure repetition before startup. A looping instance finishes only
    /// when explicitly stopped or when its host is removed.
    pub fn set_looping(&mut self, id: VideoPlaybackId, looping: bool) -> bool {
        if let Some(pending) = self.pending.iter_mut().find(|pending| pending.id == id) {
            pending.looping = looping;
            true
        } else {
            false
        }
    }

    fn play_at_layer(&mut self, asset: Handle<VideoAsset>, z_index: i32) -> VideoPlaybackId {
        self.next_id = self
            .next_id
            .checked_add(1)
            .expect("video playback identifier space must not be exhausted");
        let id = VideoPlaybackId(self.next_id);
        self.states.insert(id, VideoPlaybackState::Loading);
        self.pending.push_back(PendingPlayback {
            looping: false,
            parent: None,
            world_size: None,
            id,
            first_frame: None,
            asset,
            z_index,
            fade_out: Duration::ZERO,
            hold_frame: false,
            restore: None,
        });
        id
    }

    pub fn pause(&mut self, id: VideoPlaybackId) {
        self.controls.push_back(PlaybackControl::Pause(id));
    }

    pub fn resume(&mut self, id: VideoPlaybackId) {
        self.controls.push_back(PlaybackControl::Resume(id));
    }

    pub fn skip(&mut self, id: VideoPlaybackId) {
        self.controls.push_back(PlaybackControl::Skip(id));
    }

    pub fn pause_active(&mut self) {
        if let Some(id) = self.active {
            self.pause(id);
        }
    }

    pub fn resume_active(&mut self) {
        if let Some(id) = self.active {
            self.resume(id);
        }
    }

    pub fn skip_active(&mut self) {
        if let Some(id) = self.active {
            self.skip(id);
        }
    }

    /// Cancel loading requests as well as active playback through normal terminal events.
    pub fn stop_all(&mut self) {
        let live: Vec<_> = self.states.iter()
            .filter_map(|(id, state)| (self.hold_frames.contains(id) || matches!(state,
                VideoPlaybackState::Loading | VideoPlaybackState::Playing | VideoPlaybackState::Paused)).then_some(*id))
            .collect();
        for id in live {
            self.cancel(id);
        }
    }

    /// Active fullscreen playback, excluding independently hosted surfaces.
    pub fn active(&self) -> Option<VideoPlaybackId> {
        self.active
    }

    pub fn state(&self, id: VideoPlaybackId) -> Option<&VideoPlaybackState> {
        self.states.get(&id)
    }
}

#[derive(Default)]
struct ActiveVideo(BTreeMap<VideoPlaybackId, ActivePlayback>);

struct ActivePlayback {
    repeat: Option<(VideoAsset, DecodeSettings)>,
    awaiting_restart: bool,
    skip_blank_lead: bool,
    frame_step: Duration,
    world: Option<(Handle<Mesh>, RenderLayers)>,
    alpha_layout: Option<crate::AlphaLayout>,
    id: VideoPlaybackId,
    receiver: crossbeam_channel::Receiver<DecodeEvent>,
    frames: VecDeque<DecodedFrame>,
    surface: Option<VideoSurface>,
    root: Entity,
    audio_entity: Option<Entity>,
    position: Duration,
    duration: Option<Duration>,
    paced_position: Option<Duration>,
    paused: bool,
    started: bool,
    decoder_ended: bool,
    last_timestamp: Duration,
    audio_clock: Option<VideoAudio>,
    age: Duration,
    decoder: Option<MediaDecoder>,
    fade_out: Duration,
    exit_elapsed: Option<Duration>,
    exit_from: f32,
    restore: Option<VideoHeldFrameState>,
    restore_frame: Option<DecodedFrame>,
    hold_frame: bool,
    terminal: bool,
    stopping: bool,
}

enum VideoSurface {
    YuvI420 {
        y_image: Handle<Image>,
        u_image: Handle<Image>,
        v_image: Handle<Image>,
        image_entity: Entity,
    },
    YuvNv12 {
        y_image: Handle<Image>,
        uv_image: Handle<Image>,
        image_entity: Entity,
    },
    Rgba {
        image: Handle<Image>,
        image_entity: Entity,
    },
}

impl ActivePlayback {
    fn display_aspect(&self, width: u32, height: u32) -> f32 {
        let (width, height) = self
            .alpha_layout
            .and_then(|layout| layout.display_size(width, height))
            .unwrap_or((width, height));
        width as f32 / height as f32
    }
}

pub struct HirakuVideoPlugin;

/// Hosts update clock policy before this set; completion consumers run after it.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct VideoPlaybackSystems;

impl Plugin for HirakuVideoPlugin {
    fn build(&self, app: &mut App) {
        load_internal_shader(app);
        install_video_upload(app);
        app.insert_non_send(ActiveVideo::default());
        views::install(app);
        app.init_asset::<VideoAsset>()
            .init_asset_loader::<VideoAssetLoader>()
            .add_audio_source::<VideoAudio>()
            .add_plugins(UiMaterialPlugin::<Yuv420Material>::default())
            .add_plugins(MaterialPlugin::<Yuv420Material>::default())
            .init_resource::<VideoDecodeSettings>()
            .init_resource::<VideoPlayer>()
            .add_message::<VideoEvent>()
            .add_systems(PostUpdate, sync_video_opacity)
            .add_systems(
                Update,
                (apply_video_controls, start_pending_video, update_video)
                    .chain()
                    .in_set(VideoPlaybackSystems),
            );
    }
}

fn sync_video_opacity(
    active: NonSend<ActiveVideo>,
    mut player: ResMut<VideoPlayer>,
    mut materials: ResMut<Assets<Yuv420Material>>,
    surfaces: Query<(
        Option<&MaterialNode<Yuv420Material>>,
        Option<&MeshMaterial3d<Yuv420Material>>,
    )>,
    mut images: Query<&mut ImageNode>,
) {
    for (&id, playback) in &active.0 {
        let Some(surface) = &playback.surface else {
            continue;
        };
        let entity = match surface {
            VideoSurface::YuvI420 { image_entity, .. }
            | VideoSurface::YuvNv12 { image_entity, .. }
            | VideoSurface::Rgba { image_entity, .. } => *image_entity,
        };
        let opacity = player.opacity.get(&id).copied().unwrap_or(1.0)
            * playback
                .exit_elapsed
                .map_or(playback.exit_from, |elapsed| playback.exit_from * exit_opacity(elapsed, playback.fade_out));
        if let Ok((ui, world)) = surfaces.get(entity)
            && let Some(handle) = ui.map(|n| &n.0).or_else(|| world.map(|m| &m.0))
            && let Some(mut material) = materials.get_mut(handle)
            && material.opacity != opacity
        {
            material.opacity = opacity;
        }
        if let Ok(mut image) = images.get_mut(entity)
            && image.color.alpha() != opacity
        {
            image.color.set_alpha(opacity);
        }
    }
    let VideoPlayer {
        opacity, states, ..
    } = &mut *player;
    opacity.retain(|id, _| {
        matches!(
            states.get(id),
            Some(
                VideoPlaybackState::Loading
                    | VideoPlaybackState::Playing
                    | VideoPlaybackState::Paused
            )
        )
    });
}

fn start_pending_video(
    redraw: Option<Res<Messages<bevy::window::RequestRedraw>>>,
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    videos: Res<Assets<VideoAsset>>,
    mut audio_assets: ResMut<Assets<VideoAudio>>,
    mut player: ResMut<VideoPlayer>,
    mut active: NonSendMut<ActiveVideo>,
    decode_settings: Res<VideoDecodeSettings>,
    mut events: MessageWriter<VideoEvent>,
    parents: Query<(Option<&Node>, Option<&Transform>, Option<&RenderLayers>)>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut uploads: ResMut<VideoUploads>,
    device: Option<Res<bevy::render::renderer::RenderDevice>>,
) {
    let mut index = 0;
    let mut fullscreen_claimed = player.active.is_some();
    while index < player.pending.len() {
        let pending = &player.pending[index];
        if pending.parent.is_none() {
            if fullscreen_claimed {
                index += 1;
                continue;
            }
            // Loading fullscreen requests keep their order; independent
            // surfaces later in the queue may still proceed.
            fullscreen_claimed = true;
        }
        if pending
            .parent
            .is_some_and(|parent| parents.get(parent).is_err())
        {
            let pending = player.pending.remove(index).expect("pending index");
            player
                .states
                .insert(pending.id, VideoPlaybackState::Skipped);
            events.write(VideoEvent::Skipped { id: pending.id });
            continue;
        }
        if let Some(parent) = pending.parent {
            let (node, transform, _) = parents.get(parent).expect("parent exists");
            if (pending.world_size.is_some() && transform.is_none())
                || (pending.world_size.is_none() && node.is_none())
            {
                let pending = player.pending.remove(index).expect("pending index");
                fail_playback(
                    pending.id,
                    "video parent requires a Transform for world playback or Node for UI playback"
                        .into(),
                    &mut player,
                    &mut events,
                );
                continue;
            }
        }
        if redraw.is_some() {
            commands.write_message(bevy::window::RequestRedraw);
        }
        let Some(asset) = videos.get(&pending.asset) else {
            if let LoadState::Failed(error) = asset_server.load_state(&pending.asset) {
                let pending = player
                    .pending
                    .remove(index)
                    .expect("the inspected video request must remain queued");
                fail_playback(
                    pending.id,
                    format!("video asset failed to load: {error}"),
                    &mut player,
                    &mut events,
                );
            } else {
                index += 1;
            }
            continue;
        };
        let pending = player
            .pending
            .remove(index)
            .expect("the loaded video request must remain queued");
        if pending.first_frame.is_some() && device.is_none() {
            fail_playback(pending.id, "world video renderer is unavailable".into(), &mut player, &mut events);
            continue;
        }
        let start_paused = matches!(
            player.states.get(&pending.id),
            Some(VideoPlaybackState::Paused)
        );
        let settings = DecodeSettings {
            decoder_threads: decode_settings.decoder_threads,
            max_frame_delay: decode_settings.max_frame_delay,
        };
        let stream = match if pending.restore.is_some() {
            MediaDecoder::new_video_only(&asset.media, settings)
        } else {
            MediaDecoder::new(&asset.media, settings)
        } {
            Ok(stream) => stream,
            Err(error) => {
                fail_playback(pending.id, error.to_string(), &mut player, &mut events);
                continue;
            }
        };
        let audio = (asset.metadata.channels != 0 && pending.restore.is_none())
            .then(|| VideoAudio::new(stream.audio.clone(), asset.metadata));
        let world = pending.world_size.map(|size| {
            (
                meshes.add(Rectangle::from_size(size)),
                pending
                    .parent
                    .and_then(|parent| parents.get(parent).ok())
                    .and_then(|(_, _, layers)| layers.cloned())
                    .unwrap_or_default(),
            )
        });
        let root = if world.is_some() {
            commands
                .spawn((
                    Transform::default(),
                    Visibility::Inherited,
                    Pickable::IGNORE,
                ))
                .id()
        } else {
            commands
                .spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: px(0),
                        right: px(0),
                        top: px(0),
                        bottom: px(0),
                        justify_content: JustifyContent::Center,
                        align_items: AlignItems::Center,
                        ..default()
                    },
                    BackgroundColor(if pending.z_index == 0 || asset.alpha_layout.is_some() {
                        Color::NONE
                    } else {
                        Color::srgba(0.0, 0.0, 0.0, pending.restore.map_or(1.0, |state| state.opacity))
                    }),
                    Pickable::IGNORE,
                ))
                .id()
        };
        if let Some(parent) = pending.parent {
            commands.entity(root).insert(ChildOf(parent));
        } else {
            commands.entity(root).insert(GlobalZIndex(pending.z_index));
        }
        let audio_entity = if asset.metadata.channels == 0 || pending.restore.is_some() {
            None
        } else {
            spawn_movie_audio(&mut commands, &mut audio_assets, audio.as_ref().expect("audible playback clock").clone())
        };
        if pending.parent.is_none() {
            player.active = Some(pending.id);
        }
        if let Some(receipt) = pending.first_frame {
            uploads.0.entry(pending.id).or_default().first_frame = Some(receipt);
        }
        active.0.insert(
            pending.id,
            ActivePlayback {
                repeat: pending.looping.then(|| {
                    (
                        asset.clone(),
                        DecodeSettings {
                            decoder_threads: decode_settings.decoder_threads,
                            max_frame_delay: decode_settings.max_frame_delay,
                        },
                    )
                }),
                awaiting_restart: false,
                skip_blank_lead: pending.looping,
                frame_step: LAST_FRAME_HOLD,
                world,
                alpha_layout: asset.alpha_layout,
                id: pending.id,
                receiver: stream.video.clone(),
                frames: VecDeque::new(),
                surface: None,
                root,
                audio_entity,
                position: Duration::ZERO,
                duration: stream.duration(),
                paced_position: None,
                paused: start_paused,
                started: false,
                decoder_ended: false,
                last_timestamp: Duration::ZERO,
                audio_clock: audio,
                age: Duration::ZERO,
                decoder: Some(stream),
                fade_out: pending.fade_out,
                exit_elapsed: None,
                exit_from: 1.0,
                restore: pending.restore,
                restore_frame: None,
                hold_frame: pending.hold_frame,
                terminal: false,
                stopping: false,
            },
        );
    }
}

fn apply_video_controls(
    redraw: Option<Res<Messages<bevy::window::RequestRedraw>>>,
    mut commands: Commands,
    mut player: ResMut<VideoPlayer>,
    mut active: NonSendMut<ActiveVideo>,
    sinks: Query<&AudioSink>,
    mut events: MessageWriter<VideoEvent>,
    mut uploads: ResMut<VideoUploads>,
) {
    if !player.controls.is_empty() && redraw.is_some() {
        commands.write_message(bevy::window::RequestRedraw);
    }
    let mut deferred = VecDeque::new();
    while let Some(control) = player.controls.pop_front() {
        match control {
            PlaybackControl::Pause(id) => {
                if let Some(playback) = active.0.get_mut(&id) {
                    playback.paused = true;
                    if let Some(audio_entity) = playback.audio_entity
                        && let Ok(sink) = sinks.get(audio_entity)
                    {
                        sink.pause();
                    }
                    player.states.insert(id, VideoPlaybackState::Paused);
                } else if player.pending.iter().any(|pending| pending.id == id) {
                    player.states.insert(id, VideoPlaybackState::Paused);
                }
            }
            PlaybackControl::Resume(id) => {
                if let Some(playback) = active.0.get_mut(&id) {
                    playback.paused = false;
                    if let Some(audio_entity) = playback.audio_entity
                        && let Ok(sink) = sinks.get(audio_entity)
                    {
                        if playback.started && !player.suspended.contains(&id) {
                            sink.play();
                        }
                    }
                    player.states.insert(id, VideoPlaybackState::Playing);
                } else if player.pending.iter().any(|pending| pending.id == id) {
                    player.states.insert(id, VideoPlaybackState::Loading);
                }
            }
            PlaybackControl::Skip(id) => {
                if let Some(playback) = active.0.get_mut(&id)
                    && playback.hold_frame && !playback.stopping && playback.surface.is_some()
                {
                    if !playback.terminal {
                        if let Some(entity) = playback.audio_entity.take() {
                            if let Ok(sink) = sinks.get(entity) { sink.stop(); }
                            commands.entity(entity).try_despawn();
                        }
                        playback.decoder = None;
                        playback.frames.clear();
                        playback.terminal = true;
                        player.states.insert(id, VideoPlaybackState::Skipped);
                        if player.active == Some(id) { player.active = None; }
                        events.write(VideoEvent::Skipped { id });
                    }
                    continue;
                }
                if let Some(playback) = active.0.remove(&id) {
                    if let Some(audio_entity) = playback.audio_entity
                        && let Ok(sink) = sinks.get(audio_entity)
                    {
                        sink.stop();
                    }
                    cleanup_playback(&mut commands, &playback);
                    player.states.insert(id, VideoPlaybackState::Skipped);
                    if player.active == Some(id) {
                        player.active = None;
                    }
                    uploads.0.remove(&id);
                    if player.hold_frames.remove(&id) { events.write(VideoEvent::Stopped { id }); }
                    events.write(VideoEvent::Skipped { id });
                } else if let Some(index) =
                    player.pending.iter().position(|pending| pending.id == id)
                {
                    player.pending.remove(index);
                    player.states.insert(id, VideoPlaybackState::Skipped);
                    events.write(VideoEvent::Skipped { id });
                    if player.hold_frames.remove(&id) { events.write(VideoEvent::Stopped { id }); }
                }
            }
            PlaybackControl::Stop(id, duration) => {
                if duration.is_zero() {
                    deferred.retain(|control| !matches!(control, PlaybackControl::Stop(other, _) if *other == id));
                }
                if !duration.is_zero() && (active.0.get(&id).is_some_and(|playback| playback.restore.is_some())
                    || player.pending.iter().any(|pending| pending.id == id && pending.restore.is_some())) {
                    deferred.push_back(PlaybackControl::Stop(id, duration));
                    continue;
                }
                if let Some(mut playback) = active.0.remove(&id) {
                    if let Some(entity) = playback.audio_entity.take() {
                        if let Ok(sink) = sinks.get(entity) { sink.stop(); }
                        commands.entity(entity).try_despawn();
                    }
                    if !playback.terminal {
                        playback.terminal = true;
                        player.states.insert(id, VideoPlaybackState::Skipped);
                        events.write(VideoEvent::Skipped { id });
                    }
                    playback.decoder = None;
                    playback.frames.clear();
                    if player.active == Some(id) { player.active = None; }
                    if !duration.is_zero() && playback.surface.is_some() {
                        playback.stopping = true;
                        playback.exit_from *= playback.exit_elapsed.map_or(1.0, |elapsed| exit_opacity(elapsed, playback.fade_out));
                        playback.fade_out = duration;
                        playback.exit_elapsed = Some(Duration::ZERO);
                        active.0.insert(id, playback);
                    } else {
                        cleanup_playback(&mut commands, &playback);
                        uploads.0.remove(&id);
                        player.hold_frames.remove(&id);
                        player.held_presentations.remove(&id);
                        events.write(VideoEvent::Stopped { id });
                    }
                } else if let Some(index) = player.pending.iter().position(|pending| pending.id == id) {
                    player.pending.remove(index);
                    player.hold_frames.remove(&id);
                    player.held_presentations.remove(&id);
                    player.states.insert(id, VideoPlaybackState::Skipped);
                    events.write(VideoEvent::Skipped { id });
                    events.write(VideoEvent::Stopped { id });
                } else if player.states.contains_key(&id) {
                    // A stop after a terminal failure/completion has no surface left.
                    events.write(VideoEvent::Stopped { id });
                }
            }
        }
    }
    player.controls.extend(deferred);
}

fn update_video(
    redraw: Option<Res<Messages<bevy::window::RequestRedraw>>>,
    mut commands: Commands,
    time: Res<Time>,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<Yuv420Material>>,
    mut nodes: Query<&mut Node>,
    sinks: Query<&AudioSink>,
    mut player: ResMut<VideoPlayer>,
    mut active: NonSendMut<ActiveVideo>,
    mut events: MessageWriter<VideoEvent>,
    mut uploads: ResMut<VideoUploads>,
    material_nodes: Query<(
        Option<&MaterialNode<Yuv420Material>>,
        Option<&MeshMaterial3d<Yuv420Material>>,
    )>,
    mut image_nodes: Query<&mut ImageNode>,
    mut backgrounds: Query<&mut BackgroundColor>,
    roots: Query<Entity>,
    mut audio_assets: ResMut<Assets<VideoAudio>>,
) {
    active.0.retain(|id, playback| {
        let paused = playback.paused || player.suspended.contains(id);
        let scale = if !paused && (playback.repeat.is_none() || playback.stopping) {
            player.frame_pacing.iter().find_map(|&(target, scale)| (target == *id).then_some(scale))
        } else { None };
        let media_delta = match scale {
            None => time.delta(),
            Some(0.0) => Duration::MAX,
            Some(scale) => Duration::try_from_secs_f64(time.delta_secs_f64() / f64::from(scale)).unwrap_or(Duration::MAX),
        };
        if !roots.contains(playback.root) {
            if let Some(audio_entity) = playback.audio_entity
                && let Ok(sink) = sinks.get(audio_entity)
            {
                sink.stop();
            }
            cleanup_playback(&mut commands, playback);
            player.hold_frames.remove(id);
            if player.active == Some(*id) {
                player.active = None;
            }
            player.states.insert(*id, VideoPlaybackState::Skipped);
            if !playback.terminal { events.write(VideoEvent::Skipped { id: *id }); }
            events.write(VideoEvent::Stopped { id: *id });
            return false;
        }
        if let Some(saved) = playback.restore {
            if redraw.is_some() { commands.write_message(bevy::window::RequestRedraw); }
            // Drive bounded decode work, not wall time. Audio is disabled for
            // restoration and only the exact saved presented frame is uploaded.
            let mut ready = false;
            for _ in 0..128 {
                if let Some(decoder) = &mut playback.decoder { decoder.poll(); }
                let before = playback.frames.len();
                if let Some(result) = drain_ready_frames(&playback.receiver, &mut playback.frames) {
                    match result {
                        Ok(()) => playback.decoder_ended = true,
                        Err(error) => {
                            cleanup_playback(&mut commands, playback);
                            if player.active == Some(*id) { player.active = None; }
                            fail_playback(*id, error, &mut player, &mut events);
                            return false;
                        }
                    }
                }
                let received = playback.frames.len() > before;
                while playback.frames.front().is_some_and(|frame| Duration::from_micros(frame.timestamp.max(0) as u64) <= saved.position) {
                    let frame = playback.frames.pop_front().expect("restored frame queue checked");
                    let timestamp = Duration::from_micros(frame.timestamp.max(0) as u64);
                    playback.restore_frame = Some(frame);
                    if timestamp == saved.position { ready = true; break; }
                }
                if ready { break; }
                if playback.decoder_ended || playback.frames.front().is_some_and(|frame|
                    Duration::from_micros(frame.timestamp.max(0) as u64) > saved.position)
                {
                    cleanup_playback(&mut commands, playback);
                    if player.active == Some(*id) { player.active = None; }
                    fail_playback(*id, "saved movie frame is not present in the restored media".into(), &mut player, &mut events);
                    return false;
                }
                if !received { break; }
            }
            if ready {
                let frame = playback.restore_frame.take().expect("saved frame decoded");
                let mut upload = uploads.0.entry(*id).or_default();
                present_frame(&mut commands, &mut images, &mut materials, &mut nodes, &mut upload, playback, frame);
                playback.position = saved.position;
                playback.last_timestamp = saved.position;
                playback.restore = None;
                playback.decoder = None;
                playback.frames.clear();
                playback.terminal = true;
                playback.started = true;
                playback.exit_from = saved.opacity;
                playback.stopping = saved.exit_remaining.is_some();
                playback.fade_out = saved.exit_remaining.unwrap_or_default();
                playback.exit_elapsed = saved.exit_remaining.map(|_| Duration::ZERO);
                player.states.insert(*id, VideoPlaybackState::Finished);
                if player.active == Some(*id) { player.active = None; }
                events.write(VideoEvent::Finished { id: *id });
            }
            // The exit clock starts next update, once the frame actually exists.
            return true;
        }
        if playback.terminal && !playback.stopping { return true; }
        if playback.stopping && redraw.is_some() {
            commands.write_message(bevy::window::RequestRedraw);
        }
        let mut paced_end = false;
        if !playback.terminal {
        let mut video_upload = uploads.0.entry(*id).or_default();
        let first_upload = video_upload.awaiting_first_frame();
        let present_first = first_upload || (scale.is_some() && playback.surface.is_none());
        if first_upload && playback.surface.is_some() {
            // Never overwrite or retire the first frame while the render world
            // is still preparing its planes. Audio and playback start after it.
            if redraw.is_some() { commands.write_message(bevy::window::RequestRedraw); }
            return true;
        }
        if !first_upload { video_upload.first_frame = None; }
        playback.age += time.delta();
        if (!paused || !playback.started) && redraw.is_some() {
            commands.write_message(bevy::window::RequestRedraw);
        }
        if let Some(decoder) = &mut playback.decoder { decoder.poll(); }
        if playback
            .audio_entity
            .is_some_and(|audio_entity| sinks.get(audio_entity).is_err())
            && playback.age >= AUDIO_SINK_TIMEOUT
        {
            let id = playback.id;
            cleanup_playback(&mut commands, playback);
            if player.active == Some(id) {
                player.active = None;
            }
            fail_playback(
                id,
                "Bevy did not create an audio sink for the movie".into(),
                &mut player,
                &mut events,
            );
            return false;
        }
        if let Some(result) = drain_ready_frames(&playback.receiver, &mut playback.frames) {
            match result {
                Ok(()) => playback.decoder_ended = true,
                Err(error) => {
                    let id = playback.id;
                    cleanup_playback(&mut commands, playback);
                    if player.active == Some(id) {
                        player.active = None;
                    }
                    fail_playback(id, error, &mut player, &mut events);
                    return false;
                }
            }
        }
        if playback.decoder_ended && playback.frames.is_empty() && playback.surface.is_none() {
            cleanup_playback(&mut commands, playback);
            if player.active == Some(*id) { player.active = None; }
            fail_playback(*id, "movie ended without a presentable video frame".into(), &mut player, &mut events);
            return false;
        }
        if !playback.frames.is_empty() {
            playback.awaiting_restart = false;
        }
        if !playback.started && !playback.frames.is_empty() {
            playback.started = true;
            events.write(VideoEvent::Started { id: playback.id });
        }
        if playback.started {
            player.states.insert(
                playback.id,
                if paused {
                    VideoPlaybackState::Paused
                } else {
                    VideoPlaybackState::Playing
                },
            );
        }
        if playback.started && !paused && !playback.awaiting_restart && !present_first {
            let was_paced = playback.paced_position.is_some();
            playback.paced_position = scale.map(|_| playback.paced_position.unwrap_or(playback.position).saturating_add(media_delta));
            // Decoding every frame need not be possible at 100x. The media
            // duration still bounds the join, after the real first upload.
            paced_end = scale == Some(0.0) || playback.paced_position.zip(playback.duration)
                .is_some_and(|(position, end)| position >= end);
            let sink = playback.audio_entity.and_then(|entity| sinks.get(entity).ok());
            if !paced_end && let Some(sink) = sink {
                if scale.is_some() || was_paced {
                    let speed = scale.map_or(1.0, |s| s.recip().min(f32::MAX));
                    if sink.speed() != speed { sink.set_speed(speed); }
                }
                if sink.is_paused() { sink.play(); }
            }
            playback.position = if sink.is_some_and(|sink| !sink.empty()) {
                playback.audio_clock.as_ref().expect("audible playback clock").position()
            } else { playback.position.saturating_add(media_delta) };
        }
        // Only the newest due frame can be visible this render tick. Do not create/update
        // surfaces or publish GPU uploads for frames that have already been superseded.
        let mut due_frame = None;
        while playback.frames.front().is_some_and(|frame| {
            present_first || Duration::from_micros(frame.timestamp.max(0) as u64) <= playback.position
        }) {
            let frame = playback
                .frames
                .pop_front()
                .expect("the checked frame queue must not be empty");
            let timestamp = Duration::from_micros(frame.timestamp.max(0) as u64);
            let step = timestamp.saturating_sub(playback.last_timestamp);
            if !step.is_zero() {
                playback.frame_step = step;
            }
            playback.last_timestamp = timestamp;
            due_frame = Some(frame);
            if present_first { break; }
        }
        if let Some(frame) = due_frame {
            // Packed-alpha AMV loops may contain a fully transparent encoder
            // lead frame. Presenting it replaces the held final frame with a
            // transparent surface and exposes the black backing each cycle.
            if present_first || !playback.skip_blank_lead
                || !packed_alpha_frame_is_blank(&frame, playback.alpha_layout)
            {
                playback.skip_blank_lead = false;
                present_frame(
                    &mut commands,
                    &mut images,
                    &mut materials,
                    &mut nodes,
                    &mut video_upload,
                    playback,
                    frame,
                );
                if present_first { return true; }
            }
        }
        if paused
            && let Some(audio_entity) = playback.audio_entity
            && let Ok(sink) = sinks.get(audio_entity)
            && !sink.is_paused()
        {
            sink.pause();
        }
        }
        let audio_finished = audio_completed(
            playback.audio_entity.is_some(),
            playback
                .audio_entity
                .and_then(|entity| sinks.get(entity).ok())
                .is_some_and(AudioSinkPlayback::empty),
        );
        if playback.stopping || paced_end || (playback.decoder_ended
            && playback.frames.is_empty()
            && playback.position >= playback.last_timestamp + playback.frame_step
            && audio_finished)
        {
            if paused {
                return true;
            }
            if !playback.stopping {
            if let Some((asset, settings)) = &playback.repeat {
                match MediaDecoder::new(&asset.media, settings.clone()) {
                    Ok(stream) => {
                        if let Some(entity) = playback.audio_entity {
                            if let Ok(sink) = sinks.get(entity) {
                                sink.stop();
                            }
                            commands.entity(entity).try_despawn();
                        }
                        playback.audio_clock = (asset.metadata.channels != 0)
                            .then(|| VideoAudio::new(stream.audio.clone(), asset.metadata));
                        playback.audio_entity = if asset.metadata.channels == 0 {
                            None
                        } else {
                            spawn_movie_audio(
                                &mut commands,
                                &mut audio_assets,
                                playback.audio_clock.as_ref().expect("audible loop clock").clone(),
                            )
                        };
                        playback.receiver = stream.video.clone();
                        playback.decoder = Some(stream);
                        playback.decoder_ended = false;
                        playback.position = Duration::ZERO;
                        playback.last_timestamp = Duration::ZERO;
                        playback.age = Duration::ZERO;
                        playback.awaiting_restart = true;
                        playback.skip_blank_lead = true;
                        // Keep the old surface and upload alive until frame zero
                        // is decoded: repetition must not introduce a blank frame.
                        return true;
                    }
                    Err(error) => {
                        cleanup_playback(&mut commands, playback);
                        if player.active == Some(*id) {
                            player.active = None;
                        }
                        fail_playback(*id, error.to_string(), &mut player, &mut events);
                        return false;
                    }
                }
            }
                if playback.hold_frame {
                    playback.terminal = true;
                    playback.decoder = None;
                    playback.frames.clear();
                    if let Some(entity) = playback.audio_entity.take() {
                        commands.entity(entity).try_despawn();
                    }
                    if player.active == Some(*id) { player.active = None; }
                    player.states.insert(*id, VideoPlaybackState::Finished);
                    events.write(VideoEvent::Finished { id: *id });
                    return true;
                }
            }
            let elapsed = playback.exit_elapsed.get_or_insert(Duration::ZERO);
            if !paused {
                *elapsed = elapsed.saturating_add(media_delta);
            }
            let opacity = playback.exit_from * exit_opacity(*elapsed, playback.fade_out);
            if let Ok(mut background) = backgrounds.get_mut(playback.root) {
                if background.0.alpha() > 0.0 {
                    background.0.set_alpha(opacity);
                }
            }
            if let Some(surface) = &playback.surface {
                let image_entity = match surface {
                    VideoSurface::YuvI420 { image_entity, .. }
                    | VideoSurface::YuvNv12 { image_entity, .. }
                    | VideoSurface::Rgba { image_entity, .. } => *image_entity,
                };
                if let Ok((ui, world)) = material_nodes.get(image_entity)
                    && let Some(handle) =
                        ui.map(|node| &node.0).or_else(|| world.map(|mesh| &mesh.0))
                    && let Some(mut material) = materials.get_mut(handle)
                {
                    material.opacity = opacity;
                }
                if let Ok(mut image) = image_nodes.get_mut(image_entity) {
                    image.color.set_alpha(opacity);
                }
            }
            if opacity > 0.0 {
                return true;
            }
            let id = playback.id;
            cleanup_playback(&mut commands, playback);
            player.hold_frames.remove(&id);
            if player.active == Some(id) {
                player.active = None;
            }
            if playback.stopping {
                events.write(VideoEvent::Stopped { id });
            } else {
                player.states.insert(id, VideoPlaybackState::Finished);
                events.write(VideoEvent::Finished { id });
            }
            return false;
        }
        true
    });
    player.frame_pacing.clear();
    for (&id, playback) in &active.0 {
        if playback.terminal && playback.surface.is_some() {
            player.held_presentations.insert(id, VideoHeldFrameState {
                position: playback.last_timestamp,
                exit_remaining: playback.stopping.then(|| playback.fade_out.saturating_sub(playback.exit_elapsed.unwrap_or_default())),
                opacity: playback.exit_from * playback.exit_elapsed.map_or(1.0, |elapsed| exit_opacity(elapsed, playback.fade_out)),
            });
        }
    }
    let VideoPlayer { held_presentations, states, .. } = &mut *player;
    held_presentations.retain(|id, _| active.0.contains_key(id)
        || matches!(states.get(id), Some(VideoPlaybackState::Loading | VideoPlaybackState::Paused)));
    uploads.0.retain(|id, _| active.0.contains_key(id));
    let VideoPlayer {
        suspended, states, hold_frames, ..
    } = &mut *player;
    suspended.retain(|id| {
        hold_frames.contains(id) || matches!(
            states.get(id),
            Some(
                VideoPlaybackState::Loading
                    | VideoPlaybackState::Playing
                    | VideoPlaybackState::Paused
            )
        )
    });
}

fn exit_opacity(elapsed: Duration, duration: Duration) -> f32 {
    if duration.is_zero() {
        0.0
    } else {
        (1.0 - elapsed.as_secs_f64() / duration.as_secs_f64()).clamp(0.0, 1.0) as f32
    }
}

fn audio_completed(has_audio: bool, sink_empty: bool) -> bool {
    !has_audio || sink_empty
}

fn packed_alpha_frame_is_blank(frame: &DecodedFrame, layout: Option<crate::AlphaLayout>) -> bool {
    let Some(layout) = layout else { return false };
    let width = frame.width as usize;
    let height = frame.height as usize;
    if layout.display_size(frame.width, frame.height).is_none() {
        return false;
    }
    let (bytes, stride, channels): (&[u8], usize, usize) = match &frame.pixels {
        DecodedPixels::Planar16 { .. } | DecodedPixels::P010 { .. } => return false,
        DecodedPixels::I420Planar { y, .. } => (y, width, 1),
        DecodedPixels::I420Strided {
            planes, y_stride, ..
        }
        | DecodedPixels::Nv12Strided {
            planes, y_stride, ..
        } => (planes, *y_stride as usize, 1),
        DecodedPixels::Rgba(rgba) => (rgba, width * 4, 4),
    };
    let (first_row, first_col, rows, cols) = match layout {
        crate::AlphaLayout::Vertical => (height / 2, 0, height / 2, width),
        crate::AlphaLayout::Horizontal => (0, width / 2, height, width / 2),
    };
    (first_row..first_row + rows).all(|row| {
        let start = row * stride + first_col * channels;
        let end = start + cols * channels;
        bytes
            .get(start..end)
            .is_some_and(|line| line.chunks_exact(channels).all(|pixel| pixel[0] <= 2))
    })
}

fn present_frame(
    commands: &mut Commands,
    images: &mut Assets<Image>,
    materials: &mut Assets<Yuv420Material>,
    nodes: &mut Query<&mut Node>,
    upload: &mut VideoUpload,
    playback: &mut ActivePlayback,
    frame: DecodedFrame,
) {
    let aspect_ratio = playback.display_aspect(frame.width, frame.height);
    let (y, u, v) = match frame.pixels {
        DecodedPixels::I420Planar { y, u, v } => {
            upload.clear();
            (y, u, v)
        }
        DecodedPixels::Rgba(rgba) => {
            upload.clear();
            if let Some(VideoSurface::Rgba {
                image,
                image_entity,
            }) = playback.surface.as_ref()
            {
                replace_rgba(
                    images,
                    image,
                    frame.width,
                    frame.height,
                    rgba,
                    playback.alpha_layout.is_some() || playback.world.is_some(),
                );
                if let Ok(mut node) = nodes.get_mut(*image_entity) {
                    node.aspect_ratio = Some(aspect_ratio);
                }
                return;
            }
            replace_surface(commands, playback);
            let image = images.add(rgba_image(
                frame.width,
                frame.height,
                rgba,
                playback.alpha_layout.is_some() || playback.world.is_some(),
            ));
            let image_entity = if playback.world.is_some() {
                let material = materials.add(Yuv420Material {
                    opacity: 1.0,
                    alpha_layout: playback.alpha_layout,
                    rgba: true,
                    y: image.clone(),
                    chroma0: image.clone(),
                    chroma1: image.clone(),
                    color_transform: frame.color_transform.into(),
                    transfer: frame.transfer,
                    format: YuvPixelFormat::I420,
                });
                spawn_video_surface(
                    commands,
                    playback.root,
                    playback.world.as_ref(),
                    material,
                    aspect_ratio,
                )
            } else {
                commands
                    .spawn((
                        ImageNode::new(image.clone()),
                        Node {
                            width: percent(100),
                            max_height: percent(100),
                            aspect_ratio: Some(aspect_ratio),
                            ..default()
                        },
                        Pickable::IGNORE,
                    ))
                    .id()
            };
            if playback.alpha_layout.is_some() && playback.world.is_none() {
                let material = materials.add(Yuv420Material {
                    opacity: 1.0,
                    alpha_layout: playback.alpha_layout,
                    rgba: true,
                    y: image.clone(),
                    chroma0: image.clone(),
                    chroma1: image.clone(),
                    color_transform: frame.color_transform.into(),
                    transfer: frame.transfer,
                    format: YuvPixelFormat::I420,
                });
                commands
                    .entity(image_entity)
                    .remove::<ImageNode>()
                    .insert(MaterialNode(material));
            }
            if playback.world.is_none() {
                commands.entity(playback.root).add_child(image_entity);
            }
            if upload.awaiting_first_frame() {
                upload.track_packed([image.clone(), Handle::default(), Handle::default()], 1);
            }
            playback.surface = Some(VideoSurface::Rgba {
                image,
                image_entity,
            });
            return;
        }
        pixels @ (DecodedPixels::I420Strided { .. } | DecodedPixels::Planar16 { .. }) => {
            present_strided_frame(
                commands,
                images,
                materials,
                nodes,
                upload,
                playback,
                DecodedFrame { pixels, ..frame },
            );
            return;
        }
        pixels @ (DecodedPixels::Nv12Strided { .. } | DecodedPixels::P010 { .. }) => {
            present_nv12_frame(
                commands,
                images,
                materials,
                nodes,
                upload,
                playback,
                DecodedFrame { pixels, ..frame },
            );
            return;
        }
    };

    if let Some(VideoSurface::YuvI420 {
        y_image,
        u_image,
        v_image,
        image_entity,
    }) = playback.surface.as_ref()
    {
        replace_plane(images, y_image, frame.width, frame.height, y);
        replace_plane(images, u_image, frame.chroma_width, frame.chroma_height, u);
        replace_plane(images, v_image, frame.chroma_width, frame.chroma_height, v);
        if let Ok(mut node) = nodes.get_mut(*image_entity) {
            node.aspect_ratio = Some(aspect_ratio);
        }
        return;
    }
    replace_surface(commands, playback);

    let y_image = images.add(plane_image(frame.width, frame.height, y));
    let u_image = images.add(plane_image(frame.chroma_width, frame.chroma_height, u));
    let v_image = images.add(plane_image(frame.chroma_width, frame.chroma_height, v));
    let material = materials.add(Yuv420Material {
        opacity: 1.0,
        alpha_layout: playback.alpha_layout,
        rgba: false,
        y: y_image.clone(),
        chroma0: u_image.clone(),
        chroma1: v_image.clone(),
        color_transform: frame.color_transform.into(),
        transfer: frame.transfer,
        format: YuvPixelFormat::I420,
    });
    let image_entity = spawn_video_surface(
        commands,
        playback.root,
        playback.world.as_ref(),
        material,
        aspect_ratio,
    );
    if upload.awaiting_first_frame() {
        upload.track_packed([y_image.clone(), u_image.clone(), v_image.clone()], 3);
    }
    playback.surface = Some(VideoSurface::YuvI420 {
        y_image,
        u_image,
        v_image,
        image_entity,
    });
}

fn present_strided_frame(
    commands: &mut Commands,
    images: &mut Assets<Image>,
    materials: &mut Assets<Yuv420Material>,
    nodes: &mut Query<&mut Node>,
    upload: &mut VideoUpload,
    playback: &mut ActivePlayback,
    frame: DecodedFrame,
) {
    let wide = matches!(frame.pixels, DecodedPixels::Planar16 { .. });
    if let Some(VideoSurface::YuvI420 {
        y_image, u_image, ..
    }) = &playback.surface
    {
        if images.get(y_image).is_none_or(|image| {
            (image.texture_descriptor.format == TextureFormat::R16Float) != wide
                || image.width() != frame.width
                || image.height() != frame.height
        }) || images.get(u_image).is_none_or(|image| {
            image.width() != frame.chroma_width || image.height() != frame.chroma_height
        }) {
            replace_surface(commands, playback);
        }
    }
    let aspect_ratio = playback.display_aspect(frame.width, frame.height);
    let (y_image, u_image, v_image, image_entity) = if let Some(VideoSurface::YuvI420 {
        y_image,
        u_image,
        v_image,
        image_entity,
    }) = playback.surface.as_ref()
    {
        (
            y_image.clone(),
            u_image.clone(),
            v_image.clone(),
            *image_entity,
        )
    } else {
        replace_surface(commands, playback);
        let y_image = images.add(empty_video_plane(frame.width, frame.height, wide, false));
        let u_image = images.add(empty_video_plane(
            frame.chroma_width,
            frame.chroma_height,
            wide,
            false,
        ));
        let v_image = images.add(empty_video_plane(
            frame.chroma_width,
            frame.chroma_height,
            wide,
            false,
        ));
        let material = materials.add(Yuv420Material {
            opacity: 1.0,
            alpha_layout: playback.alpha_layout,
            rgba: false,
            y: y_image.clone(),
            chroma0: u_image.clone(),
            chroma1: v_image.clone(),
            color_transform: frame.color_transform.into(),
            transfer: frame.transfer,
            format: YuvPixelFormat::I420,
        });
        let image_entity = spawn_video_surface(
            commands,
            playback.root,
            playback.world.as_ref(),
            material,
            aspect_ratio,
        );
        playback.surface = Some(VideoSurface::YuvI420 {
            y_image: y_image.clone(),
            u_image: u_image.clone(),
            v_image: v_image.clone(),
            image_entity,
        });
        (y_image, u_image, v_image, image_entity)
    };

    if let Ok(mut node) = nodes.get_mut(image_entity) {
        node.aspect_ratio = Some(aspect_ratio);
    }

    upload.publish(frame, [y_image, u_image, v_image]);
}

fn present_nv12_frame(
    commands: &mut Commands,
    images: &mut Assets<Image>,
    materials: &mut Assets<Yuv420Material>,
    nodes: &mut Query<&mut Node>,
    upload: &mut VideoUpload,
    playback: &mut ActivePlayback,
    frame: DecodedFrame,
) {
    let wide = matches!(frame.pixels, DecodedPixels::P010 { .. });
    if let Some(VideoSurface::YuvNv12 {
        y_image, uv_image, ..
    }) = &playback.surface
    {
        if images.get(y_image).is_none_or(|image| {
            (image.texture_descriptor.format == TextureFormat::R16Float) != wide
                || image.width() != frame.width
                || image.height() != frame.height
        }) || images.get(uv_image).is_none_or(|image| {
            image.width() != frame.chroma_width || image.height() != frame.chroma_height
        }) {
            replace_surface(commands, playback);
        }
    }
    let aspect_ratio = playback.display_aspect(frame.width, frame.height);

    let (y_image, uv_image, image_entity) = if let Some(VideoSurface::YuvNv12 {
        y_image,
        uv_image,
        image_entity,
    }) = playback.surface.as_ref()
    {
        (y_image.clone(), uv_image.clone(), *image_entity)
    } else {
        replace_surface(commands, playback);

        let y_image = images.add(empty_video_plane(frame.width, frame.height, wide, false));

        let uv_image = images.add(empty_video_plane(
            frame.chroma_width,
            frame.chroma_height,
            wide,
            true,
        ));

        let dummy_image = images.add(empty_plane_image(1, 1));

        let material = materials.add(Yuv420Material {
            opacity: 1.0,
            alpha_layout: playback.alpha_layout,
            rgba: false,
            y: y_image.clone(),
            chroma0: uv_image.clone(),
            chroma1: dummy_image.clone(),
            color_transform: frame.color_transform.into(),
            transfer: frame.transfer,
            format: YuvPixelFormat::Nv12,
        });

        let image_entity = spawn_video_surface(
            commands,
            playback.root,
            playback.world.as_ref(),
            material,
            aspect_ratio,
        );

        playback.surface = Some(VideoSurface::YuvNv12 {
            y_image: y_image.clone(),
            uv_image: uv_image.clone(),
            image_entity,
        });

        (y_image, uv_image, image_entity)
    };

    if let Ok(mut node) = nodes.get_mut(image_entity) {
        node.aspect_ratio = Some(aspect_ratio);
    }

    upload.publish(frame, [y_image, uv_image, Handle::default()]);
}

fn spawn_video_surface(
    commands: &mut Commands,
    root: Entity,
    world: Option<&(Handle<Mesh>, RenderLayers)>,
    material: Handle<Yuv420Material>,
    aspect_ratio: f32,
) -> Entity {
    let entity = if let Some((mesh, layers)) = world {
        commands
            .spawn((
                Mesh3d(mesh.clone()),
                MeshMaterial3d(material),
                layers.clone(),
                Transform::default(),
                Visibility::Inherited,
                Pickable::IGNORE,
            ))
            .id()
    } else {
        commands
            .spawn((
                MaterialNode(material),
                Node {
                    width: percent(100),
                    max_height: percent(100),
                    aspect_ratio: Some(aspect_ratio),
                    ..default()
                },
                Pickable::IGNORE,
            ))
            .id()
    };
    commands.entity(root).add_child(entity);
    entity
}

fn replace_surface(commands: &mut Commands, playback: &mut ActivePlayback) {
    let entity = match playback.surface.take() {
        Some(VideoSurface::YuvI420 { image_entity, .. }) => image_entity,
        Some(VideoSurface::Rgba { image_entity, .. }) => image_entity,
        Some(VideoSurface::YuvNv12 { image_entity, .. }) => image_entity,
        None => return,
    };
    commands.entity(entity).try_despawn();
}

fn cleanup_playback(commands: &mut Commands, playback: &ActivePlayback) {
    commands.entity(playback.root).try_despawn();
    if let Some(audio_entity) = playback.audio_entity {
        commands.entity(audio_entity).try_despawn();
    }
}

/// Identifies a movie's separately decoded audio track for host mixer routing.
#[derive(Component)]
pub struct MovieAudioTrack;

fn spawn_movie_audio(
    commands: &mut Commands,
    audio_assets: &mut Assets<VideoAudio>,
    audio: VideoAudio,
) -> Option<Entity> {
    let audio = audio_assets.add(audio);
    Some(
        commands
            .spawn((MovieAudioTrack, AudioPlayer(audio), PlaybackSettings::ONCE.paused()))
            .id(),
    )
}

fn drain_ready_frames(
    receiver: &crossbeam_channel::Receiver<DecodeEvent>,
    queue: &mut VecDeque<DecodedFrame>,
) -> Option<Result<(), String>> {
    let mut terminal = None;
    while queue.len() < 3 {
        let Ok(event) = receiver.try_recv() else {
            break;
        };
        match event {
            DecodeEvent::Frame(frame) => queue.push_back(frame),
            DecodeEvent::End => terminal = Some(Ok(())),
            DecodeEvent::Error(error) => terminal = Some(Err(error)),
        }
    }
    terminal
}

fn fail_playback(
    id: VideoPlaybackId,
    error: String,
    player: &mut VideoPlayer,
    events: &mut MessageWriter<VideoEvent>,
) {
    player.hold_frames.remove(&id);
    player
        .states
        .insert(id, VideoPlaybackState::Failed(error.clone()));
    events.write(VideoEvent::Failed { id, error });
}

fn replace_plane(
    images: &mut Assets<Image>,
    handle: &Handle<Image>,
    width: u32,
    height: u32,
    data: Vec<u8>,
) {
    if let Some(mut image) = images.get_mut(handle) {
        let size = image.texture_descriptor.size;
        if size.width == width
            && size.height == height
            && image.texture_descriptor.format == TextureFormat::R8Unorm
        {
            image.data = Some(data);
        } else {
            *image = plane_image(width, height, data);
        }
    }
}

fn plane_image(width: u32, height: u32, data: Vec<u8>) -> Image {
    Image::new(
        Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        data,
        TextureFormat::R8Unorm,
        // Each decoded frame moves to the GPU; no main-world copy is kept or
        // cloned at extraction. Replacing `data` uploads the next frame.
        RenderAssetUsages::RENDER_WORLD,
    )
}

fn empty_plane_image(width: u32, height: u32) -> Image {
    Image::new_fill(
        Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        &[0],
        TextureFormat::R8Unorm,
        RenderAssetUsages::RENDER_WORLD,
    )
}

fn empty_video_plane(width: u32, height: u32, wide: bool, interleaved: bool) -> Image {
    if !wide {
        return if interleaved {
            empty_uv_plane_image(width, height)
        } else {
            empty_plane_image(width, height)
        };
    }
    Image::new_fill(
        Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        if interleaved { &[0, 0, 0, 0] } else { &[0, 0] },
        if interleaved {
            TextureFormat::Rg16Float
        } else {
            TextureFormat::R16Float
        },
        RenderAssetUsages::RENDER_WORLD,
    )
}

fn empty_uv_plane_image(width: u32, height: u32) -> Image {
    Image::new_fill(
        Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        &[0, 0],
        TextureFormat::Rg8Unorm,
        RenderAssetUsages::RENDER_WORLD,
    )
}

fn replace_rgba(
    images: &mut Assets<Image>,
    handle: &Handle<Image>,
    width: u32,
    height: u32,
    data: Vec<u8>,
    shader_decodes_transfer: bool,
) {
    if let Some(mut image) = images.get_mut(handle) {
        let size = image.texture_descriptor.size;
        if size.width == width
            && size.height == height
            && image.texture_descriptor.format
                == if shader_decodes_transfer {
                    TextureFormat::Rgba8Unorm
                } else {
                    TextureFormat::Rgba8UnormSrgb
                }
        {
            image.data = Some(data);
        } else {
            *image = rgba_image(width, height, data, shader_decodes_transfer);
        }
    }
}

fn rgba_image(width: u32, height: u32, data: Vec<u8>, shader_decodes_transfer: bool) -> Image {
    Image::new(
        Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        data,
        if shader_decodes_transfer {
            TextureFormat::Rgba8Unorm
        } else {
            TextureFormat::Rgba8UnormSrgb
        },
        RenderAssetUsages::RENDER_WORLD,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transparent_packed_alpha_lead_is_skipped_but_visible_frame_is_kept() {
        let frame = |alpha: u8| DecodedFrame {
            timestamp: 0,
            width: 4,
            height: 4,
            chroma_width: 2,
            chroma_height: 2,
            color_transform: hiraku_codec::YuvColorTransform::from_luma_coefficients(
                0.2126, 0.0722, false,
            ),
            transfer: hiraku_codec::TransferFunction::Srgb,
            pixels: DecodedPixels::I420Planar {
                y: [vec![60; 8], vec![alpha; 8]].concat(),
                u: vec![128; 4],
                v: vec![128; 4],
            },
        };
        assert!(packed_alpha_frame_is_blank(
            &frame(0),
            Some(crate::AlphaLayout::Vertical)
        ));
        assert!(!packed_alpha_frame_is_blank(
            &frame(255),
            Some(crate::AlphaLayout::Vertical)
        ));
        assert!(!packed_alpha_frame_is_blank(&frame(0), None));
    }

    #[test]
    fn world_video_rejects_invalid_size_and_non_spatial_parent() {
        let mut app = control_app();
        app.add_systems(Update, start_pending_video);
        let parent = app.world_mut().spawn_empty().id();
        let (id, receipt) = {
            let mut player = app.world_mut().resource_mut::<VideoPlayer>();
            assert!(
                player
                    .play_world(Handle::default(), parent, Vec2::ZERO)
                    .is_err()
            );
            assert!(player.pending.is_empty());
            player
                .play_world(Handle::default(), parent, Vec2::new(16.0, 9.0))
                .expect("size")
        };
        app.update();
        assert!(!receipt.uploaded());
        assert!(matches!(
            app.world().resource::<VideoPlayer>().state(id),
            Some(VideoPlaybackState::Failed(_))
        ));
    }

    pub(super) fn control_app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<VideoAsset>()
            .init_resource::<Assets<VideoAudio>>()
            .init_resource::<Assets<Mesh>>()
            .init_resource::<VideoPlayer>()
            .init_resource::<VideoUploads>()
            .init_resource::<VideoDecodeSettings>()
            .add_message::<VideoEvent>();
        app.insert_non_send(ActiveVideo::default());
        app
    }

    #[test]
    fn playback_ids_are_monotonic_and_controls_are_available_without_a_backend() {
        let mut player = VideoPlayer::default();
        let first = player.play(Handle::default());
        let second = player.play(Handle::default());
        assert_eq!(first, VideoPlaybackId(1));
        assert_eq!(second, VideoPlaybackId(2));
        assert_eq!(player.state(first), Some(&VideoPlaybackState::Loading));
        player.pause(first);
        player.resume(first);
        player.skip(first);
        assert_eq!(player.controls.len(), 3);
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;

    fn held_movie() -> (App, VideoPlaybackId, Entity, Entity) {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<VideoPlayer>()
            .init_resource::<VideoUploads>()
            .init_resource::<Assets<Image>>()
            .init_resource::<Assets<Yuv420Material>>()
            .init_resource::<Assets<VideoAudio>>()
            .add_message::<VideoEvent>()
            .add_systems(Update, (apply_video_controls, update_video).chain());
        let root = app.world_mut().spawn(BackgroundColor(Color::BLACK)).id();
        let image = app.world_mut().spawn((ImageNode::default(), ChildOf(root))).id();
        let id = VideoPlaybackId(1);
        let mut player = app.world_mut().resource_mut::<VideoPlayer>();
        player.next_id = 1;
        player.active = Some(id);
        player.states.insert(id, VideoPlaybackState::Playing);
        let playback = ActivePlayback {
            repeat: None, awaiting_restart: false, skip_blank_lead: false,
            frame_step: LAST_FRAME_HOLD, world: None, alpha_layout: None, id,
            receiver: crossbeam_channel::unbounded().1, frames: VecDeque::new(),
            surface: Some(VideoSurface::Rgba { image: Handle::default(), image_entity: image }),
            root, audio_entity: None, position: Duration::from_secs(1), paused: false,
            duration: None, paced_position: None,
            started: true, decoder_ended: true, last_timestamp: Duration::ZERO,
            audio_clock: None,
            age: Duration::ZERO, decoder: None, fade_out: Duration::ZERO,
            exit_elapsed: None, hold_frame: true, terminal: false, stopping: false,
            exit_from: 1.0, restore: None, restore_frame: None,
        };
        app.insert_non_send(ActiveVideo(BTreeMap::from([(id, playback)])));
        (app, id, root, image)
    }

    #[test]
    fn slow_decoder_does_not_extend_a_joined_clips_scaled_duration() {
        let (mut app, id, _, _) = held_movie();
        {
            let mut active = app.world_mut().non_send_mut::<ActiveVideo>();
            let playback = active.0.get_mut(&id).unwrap();
            playback.decoder_ended = false;
            playback.duration = Some(Duration::from_secs(8));
            playback.position = Duration::ZERO;
        }
        app.world_mut().resource_mut::<Time>().advance_by(Duration::from_secs(1));
        for expected in [VideoPlaybackState::Playing, VideoPlaybackState::Finished] {
            app.world_mut().resource_mut::<VideoPlayer>().pace_frame(id, 0.25);
            app.update();
            assert_eq!(app.world().resource::<VideoPlayer>().state(id), Some(&expected));
        }
    }

    #[test]
    fn pending_restore_keeps_snapshot_and_stop_waits_for_readiness_but_cancel_does_not() {
        let mut app = super::tests::control_app();
        app.add_systems(Update, apply_video_controls);
        let saved = VideoHeldFrameState { position: Duration::from_secs(1), exit_remaining: None, opacity: 1.0 };
        let id = app.world_mut().resource_mut::<VideoPlayer>().restore_held_frame(Handle::default(), saved).unwrap();
        app.world_mut().resource_mut::<VideoPlayer>().stop(id, Duration::from_nanos(1));
        app.update();
        assert_eq!(app.world().resource::<VideoPlayer>().held_frame_state(id), Some(saved));
        assert!(app.world().resource::<VideoPlayer>().pending.iter().any(|pending| pending.id == id));
        app.world_mut().resource_mut::<VideoPlayer>().cancel(id);
        app.update();
        assert!(app.world().resource::<VideoPlayer>().pending.is_empty());
        assert_eq!(app.world().resource::<VideoPlayer>().state(id), Some(&VideoPlaybackState::Skipped));
    }
}
