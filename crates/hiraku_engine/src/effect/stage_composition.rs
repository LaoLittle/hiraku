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
use std::sync::{Arc, Mutex};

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

#[derive(Clone)]
struct Reveal {
    mask: Option<Handle<Image>>,
    softness: f32,
    progress: f32,
}

#[derive(Clone)]
struct Request {
    reveal: Option<Reveal>,
    interrupted: Option<(u64, Arc<Mutex<CompositionGpuStatus>>)>,
    // A new receipt per command: pipelined rendering may acknowledge an old
    // capture after main has started a reveal, cleared, or begun another pair.
    receipt: Arc<Mutex<CompositionGpuStatus>>,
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

    fn begin_capture(&mut self, interrupted: Option<(u64, Arc<Mutex<CompositionGpuStatus>>)>) {
        self.generation = self.generation.wrapping_add(1);
        self.request = Some(Request {
            reveal: None,
            interrupted,
            receipt: Arc::new(Mutex::new(CompositionGpuStatus::Pending)),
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
            receipt: Arc::new(Mutex::new(status)),
        });
    }

    pub(crate) fn set_progress(&mut self, progress: f32) {
        if let Some(request) = &mut self.request
            && let Some(reveal) = &mut request.reveal
        {
            if (0.0..=1.0).contains(&progress) {
                reveal.progress = progress;
            } else {
                *request.receipt.lock().unwrap() =
                    CompositionGpuStatus::Failed("invalid stage reveal progress");
            }
        }
    }

    pub(crate) fn status(&self) -> CompositionGpuStatus {
        self.request.as_ref().map_or(CompositionGpuStatus::Idle, |r| *r.receipt.lock().unwrap())
    }

    pub(crate) fn clear(&mut self) {
        self.request = None;
        self.destination_ready = true;
    }

    #[cfg(test)]
    pub(crate) fn mark_captured_for_test(&mut self) {
        if let Some(request) = &self.request {
            *request.receipt.lock().unwrap() = CompositionGpuStatus::Captured;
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
        *capture_frame.request.as_ref().unwrap().receipt.lock().unwrap() = Captured;
        gpu.reveal(None, 0.0);
        assert_eq!(capture_frame.status(), Captured);
        assert_eq!(gpu.status(), Pending);
        let reveal_frame = gpu.clone();
        gpu.clear();
        gpu.capture();
        *reveal_frame.request.unwrap().receipt.lock().unwrap() = Complete;
        assert_ne!(gpu.generation, capture_frame.generation);
        assert_eq!(gpu.status(), Pending);
        gpu.clear();
        assert_eq!(gpu.status(), Idle);
    }

    #[test]
    fn reveal_requires_an_acknowledged_capture() {
        let mut gpu = CompositionGpu::default();
        gpu.capture();
        gpu.reveal(None, 0.0);
        assert!(matches!(gpu.status(), Failed(_)));
    }
}
