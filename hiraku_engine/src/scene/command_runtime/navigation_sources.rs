use crate::scene::command_runtime::{NavigationKind, PendingScriptCommands, QueuedSceneCommand, RuntimeCommand, ScriptCommand, ScriptRuntimeState, SequencedScriptCommand, VfsResource};
use bevy::prelude::*;
use crate::{
    script::{story::{RuntimeGeneration, StoryProgram}},
    storage::StorageTask,
};

pub(super) struct NavigationSource {
    sequence: u64,
    generation: RuntimeGeneration,
    /// How far this program was widened; `None` is the target's own closure.
    stage: Option<crate::script::project::Widening>,
    task: StorageTask<StoryProgram>,
}

impl std::fmt::Debug for NavigationSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NavigationSource")
            .field("sequence", &self.sequence)
            .field("generation", &self.generation)
            .finish()
    }
}

pub(super) enum NavigationProgram {
    NotRequired,
    Waiting,
    Ready(Result<crate::script::story::StoryRuntime, String>),
    Cancelled,
}

pub(super) fn load_navigation_program(
    vfs: &crate::vfs::HdpVfs,
    target: &str,
) -> Result<StoryProgram, String> {
    crate::script::story::compile_story_program(vfs, target)
}

impl PendingScriptCommands {
    pub(crate) fn is_preparing_navigation(&self) -> bool {
        self.navigation_source.is_some()
    }

    pub(super) fn navigation_program(
        &mut self,
        vfs: &VfsResource,
        runtime: &ScriptRuntimeState,
        settings: &crate::storage::UserSettings,
        redraw: &mut crate::redraw::Redraw,
    ) -> NavigationProgram {
        let Some(SequencedScriptCommand {
            sequence,
            command:
                QueuedSceneCommand::Script(ScriptCommand::Runtime(RuntimeCommand::Navigate {
                    request,
                    program,
                })),
            ..
        }) = self.items.front()
        else {
            self.navigation_source = None;
            return NavigationProgram::NotRequired;
        };
        if self.navigation_source.as_ref().is_some_and(|source| source.sequence != *sequence) {
            self.navigation_source = None;
        }
        // Calls enter the existing linked project; explicit host restarts
        // already carry their compiled program. Neither needs another read.
        if request.kind == NavigationKind::Call || program.is_some() {
            return NavigationProgram::NotRequired;
        }
        let loaded = if let Some(source) = self.navigation_source.as_mut() {
            if source.generation != runtime.generation() {
                self.navigation_source = None;
                return NavigationProgram::Cancelled;
            }
            let Some(result) = source.task.take() else {
                if !hiraku_storage::has_runtime_waker() { redraw.request(); }
                return NavigationProgram::Waiting;
            };
            let stage = source.stage;
            self.navigation_source = None;
            Some((result, stage))
        } else { None };
        let target = crate::script::navigation::resolve_navigation_path(
            &vfs.0,
            request
                .origin
                .as_deref()
                .or(runtime.current_script.as_deref()),
            &request.path,
        );
        let candidate = loaded.or_else(|| runtime.story()?.program_for_path(&target).map(|program| (Ok(program), None)));
        let stage = if let Some((program, stage)) = candidate {
            let program = match program { Ok(program) => program, Err(error) => return NavigationProgram::Ready(Err(error)) };
            match crate::script::story::StoryRuntime::prepare_navigation(program, runtime.story(), request, settings) {
                Err(error) if error.needs_wider_program() && let Some(wider) = crate::script::project::Widening::next(stage) => Some(wider),
                result => return NavigationProgram::Ready(result.map_err(|error| error.to_string())),
            }
        } else { None };
        let vfs = vfs.0.clone();
        let libraries = runtime.story().map(crate::script::story::StoryRuntime::library_paths).unwrap_or_default();
        self.navigation_source = Some(NavigationSource {
            sequence: *sequence,
            generation: runtime.generation(),
            stage,
            task: StorageTask::spawn(async move {
                match stage {
                    Some(wider) => wider.compile(&vfs, &target, &libraries),
                    None => load_navigation_program(&vfs, &target),
                }
            }),
        });
        if !hiraku_storage::has_runtime_waker() {
            redraw.request();
        }
        NavigationProgram::Waiting
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
