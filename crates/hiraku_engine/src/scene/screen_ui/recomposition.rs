use std::collections::BTreeMap;
use crate::{ui::ScreenSpec, glossary::TermCatalog, texture::TextureCatalog};
use bevy::prelude::*;
use crate::{script::story::RuntimeGeneration, storage::StorageTask};
use std::sync::Arc;

#[derive(Default)]
pub(crate) struct RecompositionJobs {
    pub(super) pending: BTreeMap<Entity, PendingRecomposition>,
    pub(super) awaiting_assets: BTreeMap<Entity, AwaitingScreenAssets>,
}

/// Holds a freshly evaluated `ScreenSpec` and strong handles to its blocking
/// textures/shaders while keeping the previous mounted subtree visible on `root`
/// until CPU decoding + GPU upload complete (or fail cleanly).
pub(super) struct AwaitingScreenAssets {
    pub(super) generation: Option<RuntimeGeneration>,
    pub(super) globals: Arc<BTreeMap<String, hiraku_script::Value>>,
    pub(super) screen: ScreenSpec,
    pub(super) wait_images: Vec<Handle<Image>>,
    pub(super) wait_shaders: Vec<Handle<Shader>>,
}

pub(super) struct PendingRecomposition {
    pub(super) generation: Option<RuntimeGeneration>,
    pub(super) globals: Arc<BTreeMap<String, hiraku_script::Value>>,
    pub(super) renderer: Arc<crate::script::ui::UiComposition>,
    state: State,
}

enum State {
    Running {
        activity: hiraku_storage::RuntimeActivity,
        task: StorageTask<RecomposedScreen>,
    },
    Ready(Option<Result<ScreenSpec, String>>),
}

struct RecomposedScreen {
    screen: ScreenSpec,
    activity: hiraku_storage::RuntimeActivity,
}

impl PendingRecomposition {
    pub(super) fn is_current(&self) -> bool {
        match &self.state {
            State::Running { activity, .. } => activity.is_current(),
            State::Ready(_) => true,
        }
    }

    /// Accept preparation before trying to retire an interaction's subtree.
    /// Releasing the leases lets a parked mandatory release run next frame.
    pub(super) fn publish(&mut self) -> bool {
        let State::Running { task, .. } = &mut self.state else {
            return false;
        };
        let Some(result) = task.take() else {
            return false;
        };
        let (screen, worker_activity) = match result {
            Ok(result) => (Ok(result.screen), Some(result.activity)),
            Err(error) => (Err(error), None),
        };
        let running = std::mem::replace(&mut self.state, State::Ready(Some(screen)));
        drop(running);
        drop(worker_activity);
        true
    }

    pub(super) fn take_ready(&mut self) -> Option<Result<ScreenSpec, String>> {
        match &mut self.state {
            State::Ready(result) => result.take(),
            State::Running { .. } => None,
        }
    }

    pub(super) fn start(
        generation: Option<RuntimeGeneration>,
        globals: &BTreeMap<String, hiraku_script::Value>,
        renderer: Arc<crate::script::ui::UiComposition>,
        textures: TextureCatalog,
        terms: TermCatalog,
    ) -> Result<Self, String> {
        let activity =
            hiraku_storage::begin_runtime_activity().map_err(|error| error.to_string())?;
        let worker_activity =
            hiraku_storage::begin_runtime_activity().map_err(|error| error.to_string())?;
        let globals = Arc::new(globals.clone());
        let worker_globals = globals.clone();
        let worker_renderer = renderer.clone();
        let task = StorageTask::spawn(async move {
            if !worker_activity.is_current() {
                return Err("UI recomposition session was reset".into());
            }
            let screen = worker_renderer
                .render(&worker_globals, &textures, &terms)
                .map_err(|error| error.to_string())?;
            // Once a result is published, the host exclusively owns this input
            // snapshot and can transfer it into the committed composition.
            drop(worker_globals);
            Ok(RecomposedScreen {
                screen,
                activity: worker_activity,
            })
        });
        Ok(Self {
            generation,
            globals,
            renderer,
            state: State::Running { activity, task },
        })
    }
}
