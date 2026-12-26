//! Movie playback completes at natural end/skip; explicit stop fades the held frame.
use std::collections::BTreeMap;
use serde::{Deserialize, Serialize};
use hiraku_script::native::{NativeError, NativeRegistry};
use crate::script::capabilities::{StoryHostContext, StoryEffect};
use hiraku_script::{ScriptDuration, Value};

#[derive(Clone, Copy, hiraku_script::HksHandle)]
#[hks(name = "MovieBuilder", handle_type = 46)]
struct MovieBuilder(u64);
#[derive(Clone, Copy, hiraku_script::HksHandle)]
#[hks(name = "MovieStopBuilder", handle_type = 47)]
struct MovieStopBuilder(u64);
#[derive(Clone, Copy, hiraku_script::HksHandle)]
#[hks(name = "MovieOperation", handle_type = 145)]
struct MovieOperation(u64);
#[derive(Clone, Copy, hiraku_script::HksHandle)]
#[hks(name = "MovieStopOperation", handle_type = 146)]
struct MovieStopOperation(u64);
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
enum PendingMovie { Play(String), Stop { duration: std::time::Duration, target: Option<u64> } }
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct MovieState {
    next: u64,
    pending: BTreeMap<u64, PendingMovie>,
}
impl MovieState {
    pub(crate) fn discard_builders(&mut self) { self.pending.clear(); }
    pub(crate) fn has_pending_builders(&self) -> bool { !self.pending.is_empty() }
    pub(crate) fn referenced_operations(&self) -> impl Iterator<Item = u64> + '_ {
        self.pending.values().filter_map(|pending| match pending {
            PendingMovie::Stop { target, .. } => *target,
            PendingMovie::Play(_) => None,
        })
    }
    fn insert(&mut self, pending: PendingMovie) -> Result<u64, NativeError> {
        let id = self.next.checked_add(1).ok_or_else(|| NativeError::message("movie handles exhausted"))?;
        self.next = id;
        self.pending.insert(id, pending);
        Ok(id)
    }
}
pub(crate) fn register(registry: &mut NativeRegistry<StoryHostContext>) {
    api::register_hks(registry).expect("movie API must be consistent");
    registry.removed_function("stopMovie", "use movie.stop(playback).time(duration).await(), or movie.stop() for the current frame").expect("removed movie stop diagnostic");
    registry.removed_selector("MovieBuilder", "fadeOut", "await playback, then movie.stop(playback).time(duration).await() to fade only its held frame").expect("movie fade migration metadata");
    registry.removed_selector("MovieBuilder", "nonBlocking", "preserve background auto-exit with seq { let playback = movie(path); playback.await(); movie.stop(playback).time(exitDuration).await() } (default exitDuration 0s); movie(path) alone retains its final frame").expect("movie lifecycle migration metadata");
    registry.set_migration_hint(hiraku_script::native::stable_builtin_id("MovieStopBuilder.time"), "time requires Duration; use movie.stop().time(1s)").expect("movie time migration hint");
}
#[hiraku_script::hks_module(effect = effect)]
mod api {
    use crate::script::capabilities::movie::{MovieBuilder, MovieOperation, MovieStopBuilder, MovieStopOperation, NativeError, PendingMovie, ScriptDuration, StoryEffect, StoryHostContext, Value};
    #[hks(name = "movie", label = "Play Movie", category = "Movie")]
    fn movie(context: &mut StoryHostContext, #[hks(label = "Movie", asset = "movie")] path: String) -> Result<MovieBuilder, NativeError> {
        if path.trim().is_empty() { return Err(NativeError::message("movie path must not be empty")); }
        context.movie.insert(PendingMovie::Play(path)).map(MovieBuilder)
    }
    #[hks(name = "stop", selector = "movie", label = "Stop Movie", category = "Movie")]
    pub(crate) fn stop_movie(context: &mut StoryHostContext, #[hks(label = "Playback")] playback: Option<MovieOperation>) -> Result<MovieStopBuilder, NativeError> {
        if let Some(playback) = playback { context.validate_operation_kind(playback.0, 145)?; }
        context.movie.insert(PendingMovie::Stop { duration: std::time::Duration::ZERO, target: playback.map(|playback| playback.0) }).map(MovieStopBuilder)
    }
    #[hks(name = "time", selector = "MovieStopBuilder", receiver, label = "Fade Duration", fluent(group = "Timing", order = 10))]
    fn stop_time(context: &mut StoryHostContext, builder: MovieStopBuilder, #[hks(label = "Duration")] value: ScriptDuration) -> Result<MovieStopBuilder, NativeError> {
        let value = crate::script::capabilities::duration(value)?;
        match context.movie.pending.get_mut(&builder.0) {
            Some(PendingMovie::Stop { duration, .. }) => *duration = value,
            _ => return Err(NativeError::message("invalid or committed movie stop builder")),
        } Ok(builder)
    }
    #[hks(name = "commit", selector = "MovieBuilder", receiver, statement_commit)]
    pub(crate) fn commit(context: &mut StoryHostContext, builder: MovieBuilder) -> Result<MovieOperation, NativeError> {
        if !matches!(context.movie.pending.get(&builder.0), Some(PendingMovie::Play(_))) {
            return Err(NativeError::message("invalid or committed movie builder"));
        }
        let Some(PendingMovie::Play(path)) = context.movie.pending.remove(&builder.0) else { unreachable!() };
        let operation = context.submit_operation_with(|operation| [StoryEffect::MovieBackground { path, operation }], Value::Unit)?;
        context.register_operation_kind(operation, 145)?;
        Ok(MovieOperation(operation))
    }
    #[hks(name = "commit", selector = "MovieStopBuilder", receiver, statement_commit)]
    fn stop_commit(context: &mut StoryHostContext, builder: MovieStopBuilder) -> Result<MovieStopOperation, NativeError> {
        let Some(PendingMovie::Stop { target, .. }) = context.movie.pending.get(&builder.0) else {
            return Err(NativeError::message("invalid or committed movie stop builder"));
        };
        if let Some(target) = target { context.validate_operation_kind(*target, 145)?; }
        let Some(PendingMovie::Stop { duration, target }) = context.movie.pending.remove(&builder.0) else { unreachable!() };
        let operation = context.submit_operation([StoryEffect::StopMovie { duration, target }], Value::Unit)?;
        context.register_operation_kind(operation, 146)?;
        Ok(MovieStopOperation(operation))
    }
    #[hks(name = "await", selector = "MovieBuilder", receiver, effect = control)]
    fn builder_await(context: &mut StoryHostContext, builder: MovieBuilder) -> Result<(), NativeError> {
        let operation = commit(context, builder)?;
        context.validate_operation_kind(operation.0, 145)?;
        context.await_operation(operation.0)
    }
    #[hks(name = "await", selector = "MovieStopBuilder", receiver, effect = control)]
    fn stop_builder_await(context: &mut StoryHostContext, builder: MovieStopBuilder) -> Result<(), NativeError> {
        let operation = stop_commit(context, builder)?;
        context.validate_operation_kind(operation.0, 146)?;
        context.await_operation(operation.0)
    }
    #[hks(name = "await", selector = "MovieOperation", receiver, effect = control)]
    fn operation_await(context: &mut StoryHostContext, operation: MovieOperation) -> Result<(), NativeError> {
        context.validate_operation_kind(operation.0, 145)?;
        context.await_operation(operation.0)
    }
    #[hks(name = "cancel", selector = "MovieOperation", receiver, effect = control)]
    fn operation_cancel(context: &mut StoryHostContext, operation: MovieOperation) -> Result<(), NativeError> {
        context.validate_operation_kind(operation.0, 145)?;
        // Playback completion does not own the held scene frame. Release that
        // exact media identity even when its original future has already settled.
        let stop = stop_movie(context, Some(operation))?;
        stop_commit(context, stop)?;
        context.cancel_operation(operation.0)
    }
    #[hks(name = "await", selector = "MovieStopOperation", receiver, effect = control)]
    pub(crate) fn stop_operation_await(context: &mut StoryHostContext, operation: MovieStopOperation) -> Result<(), NativeError> {
        context.validate_operation_kind(operation.0, 146)?;
        context.await_operation(operation.0)
    }
    #[hks(name = "cancel", selector = "MovieStopOperation", receiver, effect = control)]
    fn stop_operation_cancel(context: &mut StoryHostContext, operation: MovieStopOperation) -> Result<(), NativeError> {
        context.validate_operation_kind(operation.0, 146)?;
        context.cancel_operation(operation.0)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::capabilities::compile_story_bytecode;
    use crate::script::{story::{StoryRuntime, StoryRuntimeEvent}};
    #[test]
    fn movie_completion_can_be_joined_later_then_explicitly_faded_after_restore() {
        let code = compile_story_bytecode("movie.hks", "let playback = movie(\"clip\")\nlog(\"started\")\nplayback.await()\nmovie.stop(playback).time(1ms).await()\nlog(\"finished\")").unwrap();
        let mut runtime = StoryRuntime::new(code.clone()).unwrap();
        let Some(StoryRuntimeEvent::TaskEffect { instance, effect: StoryEffect::MovieBackground { path, operation: playback_operation }, .. }) = runtime.step().unwrap() else { panic!("movie operation effect") };
        assert_eq!(path, "clip");
        assert!(matches!(runtime.step().unwrap(), Some(StoryRuntimeEvent::Effect(StoryEffect::Log(_)))));
        runtime.complete_task_effect(instance).unwrap();
        let snapshot = runtime.snapshot().unwrap();
        let mut runtime = StoryRuntime::restore(code, snapshot).unwrap();
        let Some(StoryRuntimeEvent::TaskEffect { instance, effect: StoryEffect::StopMovie { duration, target }, .. }) = runtime.step().unwrap() else { panic!("explicit exit fade") };
        assert_eq!(target, Some(playback_operation));
        assert_eq!(duration, std::time::Duration::from_millis(1));
        assert!(runtime.step().unwrap().is_none());
        runtime.complete_task_effect(instance).unwrap();
        assert!(matches!(runtime.step().unwrap(), Some(StoryRuntimeEvent::Effect(StoryEffect::Log(_)))));
    }
    #[test]
    fn movie_modifiers_cannot_escape_into_operations() {
        for source in ["movie(\"clip\").fadeOut(1)", "stopMovie()", "movie.stop(1)", "movie.stop().time(1)", "let op = movie.stop()\nop.time(1s)"] {
            assert!(compile_story_bytecode("movie.hks", source).is_err());
        }
    }
    #[test]
    fn namespace_stop_without_playback_emits_an_untargeted_exact_fade() {
        let code = compile_story_bytecode("movie.hks", "movie.stop().time(0.000000001s).await()\nlog(\"finished\")").unwrap();
        let mut runtime = StoryRuntime::new(code).unwrap();
        let Some(StoryRuntimeEvent::TaskEffect { instance, effect: StoryEffect::StopMovie { duration, target }, .. }) = runtime.step().unwrap() else { panic!("current-frame stop") };
        assert_eq!(target, None);
        assert_eq!(duration, std::time::Duration::from_nanos(1));
        assert!(runtime.step().unwrap().is_none());
        runtime.complete_task_effect(instance).unwrap();
        assert!(matches!(runtime.step().unwrap(), Some(StoryRuntimeEvent::Effect(StoryEffect::Log(message))) if message == "finished"));
    }
    #[test]
    fn forged_movie_builder_and_operation_kinds_leave_pending_state_intact() {
        let mut context = StoryHostContext::default();
        let stop = context.movie.insert(PendingMovie::Stop { duration: std::time::Duration::from_nanos(1), target: None }).unwrap();
        let snapshot = context.movie.clone();
        assert!(api::commit(&mut context, MovieBuilder(stop)).is_err());
        assert_eq!(context.movie, snapshot);
        let id = context.movie.insert(PendingMovie::Play("clip".into())).unwrap();
        let operation = api::commit(&mut context, MovieBuilder(id)).unwrap();
        assert!(api::stop_operation_await(&mut context, MovieStopOperation(operation.0)).is_err());
        assert!(api::stop_movie(&mut context, Some(MovieOperation(u64::MAX))).is_err());
        assert!(context.operation_action.is_none());
    }
    #[test]
    fn completed_movie_cancel_restores_and_releases_only_its_own_held_media() {
        let code = compile_story_bytecode("movie.hks",
            "let first = movie(\"clip\")\nlet second = movie(\"clip\")\nlog(\"submitted\")\nfirst.await()\nfirst.cancel()\nlog(\"cancelled\")\nsecond.await()\nlog(\"second\")").unwrap();
        let mut live = StoryRuntime::new(code.clone()).unwrap();
        let Some(StoryRuntimeEvent::TaskEffect { instance: first, effect: StoryEffect::MovieBackground { operation: first_operation, .. }, .. }) = live.step().unwrap() else { panic!("first movie") };
        let Some(StoryRuntimeEvent::TaskEffect { instance: second, effect: StoryEffect::MovieBackground { operation: second_operation, .. }, .. }) = live.step().unwrap() else { panic!("second movie") };
        assert_ne!(first_operation, second_operation);
        assert!(matches!(live.step().unwrap(), Some(StoryRuntimeEvent::Effect(StoryEffect::Log(_)))));
        live.complete_task_effect(first).unwrap();
        let mut restored = StoryRuntime::restore(code, live.snapshot().unwrap()).unwrap();
        for runtime in [&mut live, &mut restored] {
            let stop = loop {
                match runtime.step().unwrap() {
                    Some(StoryRuntimeEvent::TaskEffect { instance, effect: StoryEffect::StopMovie { target, duration }, .. }) => {
                        assert_eq!(target, Some(first_operation));
                        assert!(duration.is_zero());
                        break instance;
                    }
                    Some(StoryRuntimeEvent::TaskEffect { effect: StoryEffect::MovieBackground { operation, .. }, .. }) => assert_eq!(operation, second_operation),
                    event => panic!("expected targeted held-frame stop, got {event:?}"),
                }
            };
            runtime.complete_task_effect(stop).unwrap();
            assert!(matches!(runtime.step().unwrap(), Some(StoryRuntimeEvent::Effect(StoryEffect::Log(message))) if message == "cancelled"));
            assert!(runtime.step().unwrap().is_none());
            runtime.complete_task_effect(second).unwrap();
            assert!(matches!(runtime.step().unwrap(), Some(StoryRuntimeEvent::Effect(StoryEffect::Log(message))) if message == "second"));
        }
    }
}
