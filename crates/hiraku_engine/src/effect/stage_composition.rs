//! Transient render handshake for the scene/UI composition boundary. Time and
//! story completions belong to the host. Neither requests nor pixels are saved.
use crate::render::camera::WorldCamera;
use bevy::{
    core_pipeline::schedule::Core3d,
    prelude::*,
    render::{
        Render, RenderApp, RenderStartup, RenderSystems,
        extract_component::ExtractComponentPlugin,
        extract_resource::{ExtractResource, ExtractResourcePlugin},
    },
};
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicU8, Ordering},
};

mod frozen;
pub(crate) use frozen::FrozenStage;
mod pass;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod pixel_probe;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CompositionGpuStatus {
    Idle,
    Pending,
    Captured,
    RevealReady,
    Complete,
    Failed(&'static str),
}

#[derive(Debug)]
pub(super) struct AtomicCompositionStatus {
    tag: AtomicU8,
    error: OnceLock<&'static str>,
}

impl AtomicCompositionStatus {
    const TAG_IDLE: u8 = 0;
    const TAG_PENDING: u8 = 1;
    const TAG_CAPTURED: u8 = 2;
    const TAG_REVEAL_READY: u8 = 3;
    const TAG_COMPLETE: u8 = 4;
    const TAG_FAILED: u8 = 5;

    const fn tag_of(status: CompositionGpuStatus) -> u8 {
        match status {
            CompositionGpuStatus::Idle => Self::TAG_IDLE,
            CompositionGpuStatus::Pending => Self::TAG_PENDING,
            CompositionGpuStatus::Captured => Self::TAG_CAPTURED,
            CompositionGpuStatus::RevealReady => Self::TAG_REVEAL_READY,
            CompositionGpuStatus::Complete => Self::TAG_COMPLETE,
            CompositionGpuStatus::Failed(_) => Self::TAG_FAILED,
        }
    }

    pub(super) fn new(initial: CompositionGpuStatus) -> Self {
        let error = OnceLock::new();
        if let CompositionGpuStatus::Failed(msg) = initial {
            let _ = error.set(msg);
        }
        Self {
            tag: AtomicU8::new(Self::tag_of(initial)),
            error,
        }
    }

    pub(super) fn load(&self) -> CompositionGpuStatus {
        match self.tag.load(Ordering::Acquire) {
            Self::TAG_IDLE => CompositionGpuStatus::Idle,
            Self::TAG_PENDING => CompositionGpuStatus::Pending,
            Self::TAG_CAPTURED => CompositionGpuStatus::Captured,
            Self::TAG_REVEAL_READY => CompositionGpuStatus::RevealReady,
            Self::TAG_COMPLETE => CompositionGpuStatus::Complete,
            Self::TAG_FAILED => CompositionGpuStatus::Failed(
                self.error
                    .get()
                    .copied()
                    .unwrap_or("stage composition failed"),
            ),
            _ => unreachable!("invalid CompositionGpuStatus tag"),
        }
    }

    pub(super) fn fail(&self, msg: &'static str) {
        let _ = self.error.set(msg);
        self.tag.store(Self::TAG_FAILED, Ordering::Release);
    }

    pub(super) fn acknowledge(&self, outcome: CompositionGpuStatus) -> CompositionGpuStatus {
        let mut current = self.tag.load(Ordering::Acquire);
        loop {
            if current == Self::TAG_FAILED {
                return CompositionGpuStatus::Failed(
                    self.error
                        .get()
                        .copied()
                        .unwrap_or("stage composition failed"),
                );
            }
            if current == Self::TAG_COMPLETE {
                return CompositionGpuStatus::Complete;
            }
            if let CompositionGpuStatus::Failed(msg) = outcome {
                let _ = self.error.set(msg);
            }
            let next = Self::tag_of(outcome);
            match self.tag.compare_exchange(
                current,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    return if next == Self::TAG_FAILED {
                        CompositionGpuStatus::Failed(
                            self.error
                                .get()
                                .copied()
                                .unwrap_or("stage composition failed"),
                        )
                    } else {
                        outcome
                    };
                }
                Err(actual) => current = actual,
            }
        }
    }

    #[cfg(test)]
    fn store_for_test(&self, status: CompositionGpuStatus) {
        if let CompositionGpuStatus::Failed(msg) = status {
            let _ = self.error.set(msg);
        }
        self.tag.store(Self::tag_of(status), Ordering::Release);
    }
}

#[derive(Clone)]
struct Reveal {
    mask: Option<Handle<Image>>,
    softness: f32,
    progress: f32,
}

#[derive(Clone)]
struct Request {
    reveal: Option<Reveal>,
    interrupted: Option<(u64, Arc<AtomicCompositionStatus>)>,
    // A new receipt per command: pipelined rendering may acknowledge an old
    // capture after main has started a reveal, cleared, or begun another pair.
    receipt: Arc<AtomicCompositionStatus>,
}

#[derive(Clone, Resource, ExtractResource)]
#[extract_app(RenderApp)]
pub(crate) struct CompositionGpu {
    generation: u64,
    destination_ready: bool,
    request: Option<Request>,
}

impl Default for CompositionGpu {
    fn default() -> Self {
        Self {
            generation: 0,
            destination_ready: true,
            request: None,
        }
    }
}

impl CompositionGpu {
    pub(crate) fn set_destination_ready(&mut self, ready: bool) {
        self.destination_ready = ready;
    }

    pub(crate) fn destination_ready(&self) -> bool {
        self.destination_ready
    }

    pub(crate) fn capture(&mut self) {
        self.begin_capture(None);
    }

    /// Supersede a live reveal at its last submitted visual frame, not at
    /// either immutable source or the new frame's unblended destination.
    pub(crate) fn recapture(&mut self) {
        let prior = self.request.as_ref().map(|r| (self.generation, r.receipt.clone()));
        self.begin_capture(prior);
    }

    fn begin_capture(&mut self, interrupted: Option<(u64, Arc<AtomicCompositionStatus>)>) {
        self.generation = self.generation.wrapping_add(1);
        self.request = Some(Request {
            reveal: None,
            interrupted,
            receipt: Arc::new(AtomicCompositionStatus::new(CompositionGpuStatus::Pending)),
        });
    }

    pub(crate) fn reveal(&mut self, mask: Option<Handle<Image>>, softness: f32) {
        let status = if self.status() != CompositionGpuStatus::Captured {
            CompositionGpuStatus::Failed("no captured stage to reveal")
        } else if !(0.0..=1.0).contains(&softness) {
            CompositionGpuStatus::Failed("invalid stage dissolve softness")
        } else {
            CompositionGpuStatus::Pending
        };
        self.request = Some(Request {
            reveal: Some(Reveal { mask, softness, progress: 0.0 }),
            interrupted: None,
            receipt: Arc::new(AtomicCompositionStatus::new(status)),
        });
    }

    pub(crate) fn set_progress(&mut self, progress: f32) {
        if let Some(request) = &mut self.request
            && let Some(reveal) = &mut request.reveal
        {
            if (0.0..=1.0).contains(&progress) {
                reveal.progress = progress;
            } else {
                request.receipt.fail("invalid stage reveal progress");
            }
        }
    }

    pub(crate) fn status(&self) -> CompositionGpuStatus {
        self.request
            .as_ref()
            .map_or(CompositionGpuStatus::Idle, |r| r.receipt.load())
    }

    /// Returns `true` while a GPU capture, hold, or reveal request is live.
    pub(crate) fn is_active(&self) -> bool {
        self.request.is_some()
    }

    pub(crate) fn clear(&mut self) {
        self.request = None;
        self.destination_ready = true;
    }

    #[cfg(test)]
    pub(crate) fn mark_captured_for_test(&mut self) {
        if let Some(request) = &self.request {
            request.receipt.store_for_test(CompositionGpuStatus::Captured);
        }
    }
}

#[derive(SystemSet, Debug, Hash, PartialEq, Eq, Clone)]
pub(crate) struct StageCompositionPass;

#[derive(SystemSet, Debug, Hash, PartialEq, Eq, Clone)]
pub(crate) struct StageUiBoundary;

pub(super) fn install(app: &mut App) {
    if app.get_sub_app(RenderApp).is_none() {
        return;
    }
    bevy::asset::embedded_asset!(app, "shaders/stage_composition.wesl");
    app.init_resource::<CompositionGpu>().add_plugins((
        ExtractResourcePlugin::<CompositionGpu>::default(),
        ExtractComponentPlugin::<WorldCamera>::default(),
    ));
    let render = app.sub_app_mut(RenderApp);
    render
        .add_systems(RenderStartup, pass::initialize)
        .add_systems(Core3d, pass::compose.in_set(StageCompositionPass))
        .add_systems(Render, pass::acknowledge.in_set(RenderSystems::Cleanup));
}

#[cfg(test)]
mod tests {
    use super::*;
    use CompositionGpuStatus::*;

    #[test]
    fn pipelined_frames_cannot_complete_newer_commands() {
        let mut gpu = CompositionGpu::default();
        assert_eq!(gpu.status(), Idle);
        gpu.capture();
        let capture_frame = gpu.clone();
        capture_frame.request.as_ref().unwrap().receipt.store_for_test(Captured);
        gpu.reveal(None, 0.0);
        assert_eq!(capture_frame.status(), Captured);
        assert_eq!(gpu.status(), Pending);
        let reveal_frame = gpu.clone();
        gpu.clear();
        gpu.capture();
        reveal_frame.request.unwrap().receipt.store_for_test(Complete);
        assert_ne!(gpu.generation, capture_frame.generation);
        assert_eq!(gpu.status(), Pending);
        gpu.clear();
        assert_eq!(gpu.status(), Idle);
    }

    #[test]
    fn atomic_status_preserves_terminal_failed_and_complete_states() {
        let status = AtomicCompositionStatus::new(Pending);
        assert_eq!(status.acknowledge(Captured), Captured);
        assert_eq!(status.acknowledge(RevealReady), RevealReady);
        assert_eq!(status.acknowledge(Complete), Complete);
        assert_eq!(status.acknowledge(Failed("late failure")), Complete);
        assert_eq!(status.acknowledge(Pending), Complete);
        assert_eq!(status.load(), Complete);

        let failed = AtomicCompositionStatus::new(Pending);
        assert_eq!(failed.acknowledge(Failed("gpu lost")), Failed("gpu lost"));
        assert_eq!(failed.acknowledge(Complete), Failed("gpu lost"));
        assert_eq!(failed.acknowledge(Failed("other error")), Failed("gpu lost"));
        assert_eq!(failed.load(), Failed("gpu lost"));
    }

    #[test]
    fn reveal_requires_an_acknowledged_capture() {
        let mut gpu = CompositionGpu::default();
        gpu.capture();
        gpu.reveal(None, 0.0);
        assert!(matches!(gpu.status(), Failed(_)));
    }
}
