use crate::script::capabilities::scene_visuals::{
    SceneVisualTarget, StageAnimationHandle, StageCameraTransitionHandle, StageViewTransitionHandle, StageShakeHandle, SceneEffectHandle,
};
use hiraku_script::{Value, native::{NativeError, NativeRegistry}};
use crate::script::capabilities::{StoryHostContext, StoryEffect};
#[cfg(test)]
use crate::stage::StageRuntimeCommand;

#[derive(Clone, Copy, hiraku_script::HksHandle)]
#[hks(name = "Stage", handle_type = 7)]
struct Stage(u64);

#[derive(Clone, Copy, hiraku_script::HksHandle)]
#[hks(name = "StageLoadBuilder", handle_type = 23)]
struct StageLoadBuilder(u64);

#[derive(Clone, Copy, hiraku_script::HksHandle)]
#[hks(name = "StageLoadOperation", handle_type = 114)]
struct StageLoadOperation(u64);


pub(crate) fn register(registry: &mut NativeRegistry<StoryHostContext>) {
    crate::stage::ViewClip::register_hks(registry).expect("view clip registration");
    api::register_hks(registry).expect("stage API registration");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::capabilities::{StoryNativeHost, compile_story_bytecode};
    use crate::script::story_runtime::{StoryRuntime, StoryRuntimeEvent};

    #[test]
    fn stage_load_operation_rejects_an_id_registered_for_another_kind() {
        use hiraku_script::{BuiltinCall, native::IntoHksValue};
        let mut host = StoryNativeHost::new();
        let pending = host.context.scene_visuals.begin(SceneVisualTarget::Curtain {
            color: [0; 3], opacity: 1.0, mask: None, softness: 0.0,
        }).unwrap();
        let commit = host.registry.manifest().resolve_selector("CurtainBuilder", "commit").unwrap();
        let committed = host.call(&BuiltinCall {
            builtin: commit,
            receiver: Some(crate::script::capabilities::scene_visuals::CurtainTransitionHandle(pending.0).into_hks_value()),
            arguments: vec![],
        }).unwrap();
        let crate::script::capabilities::StoryCallOutcome::Return(hiraku_script::Value::Handle { id: operation, .. }) = committed else {
            panic!("commit must return an operation handle");
        };
        let before = host.snapshot();
        for method in ["await", "cancel"] {
            let builtin = host.registry.manifest().resolve_selector("StageLoadOperation", method).unwrap();
            assert!(host.call(&BuiltinCall {
                builtin, receiver: Some(StageLoadOperation(operation).into_hks_value()), arguments: vec![],
            }).is_err());
            assert_eq!(host.snapshot(), before);
            assert!(host.context.operation_action.is_none());
        }
    }

    #[test]
    fn shake_only_modifiers_and_load_lifecycle_are_statically_distinct() {
        for source in [
            "let room = stage.open(\"room.stage.hson\"); room.camera(\"main\")",
            "let room = stage.open(\"room.stage.hson\").await(); room.camera(\"front\").randomized(false)",
            "let room = stage.open(\"room.stage.hson\").await(); room.play(\"idle\").randomized(false)",
            "let room = stage.open(\"room.stage.hson\").await(); room.showView(\"side\").randomized(false)",
            "let room = stage.open(\"room.stage.hson\").await(); let shake = room.shakeCamera(1, 1, 1); shake.randomized(false)",
        ] {
            assert!(compile_story_bytecode("invalid.hks", source).is_err(), "{source}");
        }
    }

    #[test]
    fn stage_sequence_finishes_opening_before_starting_loop() {
        let code = compile_story_bytecode(
            "stage.hks",
            r#"
            let room = stage.open("room.stage.hson").await()
            let sequence = seq {
                room.play("opening")
                room.play("idle").looped(true)
            }
            sequence.await()
            "#,
        )
        .expect("typed stage sequence");
        let mut runtime = StoryRuntime::new(code).expect("runtime");
        let Some(StoryRuntimeEvent::TaskEffect { instance, .. }) = runtime.step().expect("open") else { panic!("stage load event"); };
        runtime.complete_task_effect(instance).expect("loaded");
        let Some(StoryRuntimeEvent::TaskEffect { instance, effect, .. }) = runtime.step().expect("opening") else { panic!("opening event"); };
        assert!(matches!(&effect, StoryEffect::Spatial(StageRuntimeCommand::Play {
            name, looping: false, ..
        }) if name == "opening"));
        assert!(runtime.step().expect("opening is still playing").is_none());
        runtime.complete_task_effect(instance).expect("opened");
        let Some(StoryRuntimeEvent::TaskEffect { effect, .. }) = runtime.step().expect("idle")
        else {
            panic!("idle event");
        };
        assert!(matches!(&effect, StoryEffect::Spatial(StageRuntimeCommand::Play {
            name, looping: true, ..
        }) if name == "idle"));
    }

    #[test]
    fn stage_animation_is_typed_and_waits_for_its_own_completion() {
        let code = compile_story_bytecode(
            "stage.hks",
            r#"
            let room = stage.open("room.stage.hson").await()
            room.play("opening").await()
            room.play("idle").looped(true)
        "#,
        )
        .expect("typed model animation API");
        let mut runtime = StoryRuntime::new(code).expect("runtime");
        let Some(StoryRuntimeEvent::TaskEffect { instance, .. }) = runtime.step().expect("open") else { panic!("stage load event"); };
        runtime.complete_task_effect(instance).expect("loaded");
        let Some(StoryRuntimeEvent::TaskEffect { instance, effect, .. }) = runtime.step().expect("animation") else { panic!("stage animation event"); };
        assert!(matches!(&effect, StoryEffect::Spatial(StageRuntimeCommand::Play {
            name, looping: false, playback, ..
        }) if name == "opening" && *playback != 0));
        assert!(runtime.step().expect("waiting").is_none());
        runtime.complete_task_effect(instance)
            .expect("opening completed");
        let Some(StoryRuntimeEvent::TaskEffect { effect, .. }) = runtime.step().expect("idle") else {
            panic!("looping stage animation event");
        };
        assert!(matches!(&effect, StoryEffect::Spatial(StageRuntimeCommand::Play {
            name, looping: true, ..
        }) if name == "idle"));
    }

    #[test]
    fn stage_open_waits_for_host_before_anchoring_or_camera_commands() {
        let code = compile_story_bytecode(
            "stage.hks",
            r#"
            let room = stage.open("room.stage.hson").await()
            room.place(char("alice"), "desk")
            room.camera("closeup").time(0.5s).easing(.easeOut).await()
            room.close()
        "#,
        )
        .expect("typed spatial API");
        let mut runtime = StoryRuntime::new(code).expect("runtime");
        let Some(StoryRuntimeEvent::TaskEffect { instance, effect, .. }) = runtime.step().expect("open event") else { panic!("stage loading task"); };
        assert!(
            matches!(&effect, StoryEffect::Spatial(StageRuntimeCommand::Open { path, .. }) if path == "room.stage.hson")
        );
        assert!(runtime.step().expect("loading blocks").is_none());
        runtime.complete_task_effect(instance).expect("loaded");
        let Some(StoryRuntimeEvent::TaskEffect { effect, .. }) =
            runtime.step().expect("place event")
        else {
            panic!("placement task");
        };
        assert!(
            matches!(effect, StoryEffect::Spatial(StageRuntimeCommand::Place { actor, anchor, .. }) if actor == "alice" && anchor == "desk")
        );
    }
}

#[hiraku_script::hks_module(effect = effect)]
mod api {
    use crate::{script::capabilities::spatial_stage::{NativeError, SceneEffectHandle, SceneVisualTarget, Stage, StageAnimationHandle, StageCameraTransitionHandle, StageLoadBuilder, StageLoadOperation, StageShakeHandle, StageViewTransitionHandle, StoryEffect, StoryHostContext, Value}, stage::StageRuntimeCommand};
    use crate::script::capabilities::ActorIdentity;

    #[hks(name = "setEffect", selector = "Stage", receiver, label = "Set Effect", fluent(group = "Effects", order = 60))]
    fn set_effect(
        context: &mut StoryHostContext,
        stage: Stage,
        #[hks(label = "Effect", asset = "effect")] name: String,
        #[hks(label = "Enabled")] enabled: bool,
    ) -> Result<SceneEffectHandle, NativeError> {
        if name.trim().is_empty() {
            return Err(NativeError::message("stage effect name must not be empty"));
        }
        context.scene_visuals.begin_as(SceneVisualTarget::Spatial(StageRuntimeCommand::Effect {
                id: stage.0,
                name,
                enabled,
            }))
    }

    #[hks(name = "setLightColor", selector = "Stage", receiver, label = "Set Light Color", fluent(group = "Lighting", order = 50))]
    fn set_light_color(
        context: &mut StoryHostContext,
        stage: Stage,
        #[hks(label = "Light")] name: String,
        #[hks(label = "Red", range(0.0, 1.0, step = 0.01, decimals = 2), seed = 1.0)] red: f64,
        #[hks(label = "Green", range(0.0, 1.0, step = 0.01, decimals = 2), seed = 1.0)] green: f64,
        #[hks(label = "Blue", range(0.0, 1.0, step = 0.01, decimals = 2), seed = 1.0)] blue: f64,
    ) -> Result<SceneEffectHandle, NativeError> {
        let color = [red as f32, green as f32, blue as f32];
        if name.trim().is_empty()
            || !color
                .iter()
                .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
        {
            return Err(NativeError::message(
                "stage light color requires a name and RGB values in 0..1",
            ));
        }
        context.scene_visuals.begin_as(SceneVisualTarget::Spatial(StageRuntimeCommand::LightColor {
                id: stage.0,
                name,
                color: Some(color),
            }))
    }

    #[hks(name = "resetLightColor", selector = "Stage", receiver, label = "Reset Light Color", fluent(group = "Lighting", order = 52))]
    fn reset_light_color(
        context: &mut StoryHostContext,
        stage: Stage,
        #[hks(label = "Light")] name: String,
    ) -> Result<SceneEffectHandle, NativeError> {
        if name.trim().is_empty() {
            return Err(NativeError::message("stage light name must not be empty"));
        }
        context.scene_visuals.begin_as(SceneVisualTarget::Spatial(StageRuntimeCommand::LightColor {
                id: stage.0,
                name,
                color: None,
            }))
    }

    #[hks(name = "play", selector = "Stage", receiver, label = "Play Animation", fluent(group = "Animation", order = 30))]
    fn play(
        context: &mut StoryHostContext,
        stage: Stage,
        #[hks(label = "Animation")] name: String,
    ) -> Result<StageAnimationHandle, NativeError> {
        if name.trim().is_empty() {
            return Err(NativeError::message(
                "stage animation name must not be empty",
            ));
        }
        let handle: StageAnimationHandle =
            context
                .scene_visuals
                .begin_as(SceneVisualTarget::Spatial(StageRuntimeCommand::Play {
                    id: stage.0,
                    playback: 0,
                    name,
                    looping: false,
                }))?;
        if let Some((SceneVisualTarget::Spatial(StageRuntimeCommand::Play { playback, .. }), _)) =
            context.scene_visuals.pending.get_mut(&handle.0)
        {
            *playback = handle.0;
        }
        Ok(handle)
    }

    #[hks(name = "looped", selector = "StageAnimationBuilder", receiver, label = "Looped", fluent(group = "Playback", order = 10))]
    fn looped(
        context: &mut StoryHostContext,
        handle: StageAnimationHandle,
        #[hks(label = "Looped", seed = true)] value: bool,
    ) -> Result<StageAnimationHandle, NativeError> {
        let Some((SceneVisualTarget::Spatial(StageRuntimeCommand::Play { looping, .. }), _)) =
            context.scene_visuals.pending.get_mut(&handle.0)
        else {
            return Err(NativeError::message(
                "looped requires an uncommitted stage animation",
            ));
        };
        *looping = value;
        Ok(handle)
    }

    #[hks(name = "clipView", selector = "Stage", receiver, label = "Clip View", fluent(group = "Views", order = 44))]
    fn clip_view(
        context: &mut StoryHostContext,
        stage: Stage,
        #[hks(label = "View")] name: String,
        #[hks(label = "Clip")] clip: crate::stage::ViewClip,
    ) -> Result<SceneEffectHandle, NativeError> {
        context.scene_visuals.begin_as(SceneVisualTarget::Spatial(StageRuntimeCommand::Clip {
                id: stage.0,
                view: name,
                clip,
            }))
    }

    #[hks(name = "open", selector = "stage", label = "Open 3D Stage", category = "Stage")]
    fn open(context: &mut StoryHostContext, #[hks(label = "Stage", asset = "stage")] path: String) -> Result<StageLoadBuilder, NativeError> {
        if path.trim().is_empty() {
            return Err(NativeError::message("stage path must not be empty"));
        }
        let handle = context.scene_visuals.begin(SceneVisualTarget::Spatial(StageRuntimeCommand::Open { path, id: 0 }))?;
        if let Some((SceneVisualTarget::Spatial(StageRuntimeCommand::Open { id, .. }), _)) = context.scene_visuals.pending.get_mut(&handle.0) {
            *id = handle.0;
        }
        Ok(StageLoadBuilder(handle.0))
    }

    #[hks(name = "commit", selector = "StageLoadBuilder", receiver, statement_commit)]
    fn commit_load(context: &mut StoryHostContext, builder: StageLoadBuilder) -> Result<StageLoadOperation, NativeError> {
        use hiraku_script::native::IntoHksValue;
        let Some((SceneVisualTarget::Spatial(StageRuntimeCommand::Open { .. }), _)) = context.scene_visuals.pending.get(&builder.0) else {
            return Err(NativeError::message("stage load builder has already committed"));
        };
        let (SceneVisualTarget::Spatial(command), _) = context.scene_visuals.pending.remove(&builder.0).expect("validated stage load") else { unreachable!() };
        let id = context.submit_operation([StoryEffect::Spatial(command)], Stage(builder.0).into_hks_value())?;
        context.register_operation_kind(id, 114)?;
        Ok(StageLoadOperation(id))
    }

    #[hks(name = "await", selector = "StageLoadBuilder", receiver, result = "Stage", effect = control)]
    fn await_load_builder(context: &mut StoryHostContext, builder: StageLoadBuilder) -> Result<Value, NativeError> {
        let operation = commit_load(context, builder)?;
        await_load(context, operation)
    }

    #[hks(name = "await", selector = "StageLoadOperation", receiver, result = "Stage", effect = control)]
    fn await_load(context: &mut StoryHostContext, operation: StageLoadOperation) -> Result<Value, NativeError> {
        context.validate_operation_kind(operation.0, 114)?;
        context.await_operation(operation.0)?;
        // Control sentinel: the scheduler resumes with the submitted Stage after IO.
        Ok(Value::Unit)
    }

    #[hks(name = "cancel", selector = "StageLoadOperation", receiver, effect = control)]
    fn cancel_load(context: &mut StoryHostContext, operation: StageLoadOperation) -> Result<(), NativeError> {
        context.validate_operation_kind(operation.0, 114)?;
        context.cancel_operation(operation.0)
    }

    #[hks(name = "close", selector = "Stage", receiver, label = "Close Stage", fluent(group = "Stage", order = 70))]
    fn close(context: &mut StoryHostContext, stage: Stage) -> Result<SceneEffectHandle, NativeError> {
        context.scene_visuals.begin_as(SceneVisualTarget::Spatial(StageRuntimeCommand::Close { id: stage.0 }))
    }

    #[hks(name = "camera", selector = "Stage", receiver, label = "Camera", fluent(group = "Camera", order = 20))]
    fn camera(
        context: &mut StoryHostContext,
        stage: Stage,
        #[hks(label = "Camera")] name: String,
    ) -> Result<StageCameraTransitionHandle, NativeError> {
        context
            .scene_visuals
            .begin_as(SceneVisualTarget::Spatial(StageRuntimeCommand::Camera {
                id: stage.0,
                view: "main".into(),
                name,
                animation: crate::script::animation::AnimationSpec::Linear(0.0, false),
            }))
    }

    #[hks(name = "shakeCamera", selector = "Stage", receiver, label = "Shake Camera", fluent(group = "Camera", order = 22))]
    fn shake_camera(
        context: &mut StoryHostContext,
        stage: Stage,
        #[hks(label = "X")] x: f64,
        #[hks(label = "Y")] y: f64,
        #[hks(label = "Z")] z: f64,
    ) -> Result<StageShakeHandle, NativeError> {
        let force = bevy::prelude::Vec3::new(x as f32, y as f32, z as f32);
        if !force.is_finite() {
            return Err(NativeError::message("camera shake force must be finite"));
        }
        let handle: StageShakeHandle =
            context
                .scene_visuals
                .begin_as(SceneVisualTarget::Spatial(StageRuntimeCommand::Shake {
                    randomized: true,
                    id: stage.0,
                    view: "main".into(),
                    motion: 1,
                    force,
                    frequency: 10,
                    damping: 1.0,
                    seed: 0,
                    animation: crate::script::animation::AnimationSpec::Linear(0.5, false),
                }))?;
        if let Some((SceneVisualTarget::Spatial(StageRuntimeCommand::Shake { motion, seed, .. }), _)) =
            context.scene_visuals.pending.get_mut(&handle.0)
        {
            *motion = handle.0;
            *seed = handle.0 as u32;
        }
        Ok(handle)
    }

    #[hks(name = "randomized", selector = "StageShakeBuilder", receiver, label = "Randomized", fluent(group = "Shake", order = 12))]
    fn randomized(
        context: &mut StoryHostContext,
        handle: StageShakeHandle,
        #[hks(label = "Randomized", seed = true)] enabled: bool,
    ) -> Result<StageShakeHandle, NativeError> {
        let Some((SceneVisualTarget::Spatial(StageRuntimeCommand::Shake { randomized, .. }), _)) =
            context.scene_visuals.pending.get_mut(&handle.0)
        else {
            return Err(NativeError::message(
                "randomized requires an uncommitted stage camera shake",
            ));
        };
        *randomized = enabled;
        Ok(handle)
    }

    #[hks(name = "frequency", selector = "StageShakeBuilder", receiver, label = "Frequency", fluent(group = "Shake", order = 14))]
    fn frequency(
        context: &mut StoryHostContext,
        handle: StageShakeHandle,
        #[hks(label = "Frequency", range(1, 240, step = 1, soft_min = 1, soft_max = 60), seed = 10)] value: i64,
    ) -> Result<StageShakeHandle, NativeError> {
        let value = u32::try_from(value)
            .ok()
            .filter(|v| *v > 0)
            .ok_or_else(|| {
                NativeError::message("shake frequency must be a positive 32-bit integer")
            })?;
        let Some((SceneVisualTarget::Spatial(StageRuntimeCommand::Shake { frequency, .. }), _)) =
            context.scene_visuals.pending.get_mut(&handle.0)
        else {
            return Err(NativeError::message(
                "frequency requires an uncommitted camera shake",
            ));
        };
        *frequency = value;
        Ok(handle)
    }

    #[hks(name = "damping", selector = "StageShakeBuilder", receiver, label = "Damping", fluent(group = "Shake", order = 16))]
    fn damping(
        context: &mut StoryHostContext,
        handle: StageShakeHandle,
        #[hks(label = "Damping", range(0.0, 100.0, step = 0.05, soft_min = 0.0, soft_max = 10.0, decimals = 2), seed = 1.0)] value: f64,
    ) -> Result<StageShakeHandle, NativeError> {
        let value = value as f32;
        if !value.is_finite() || value < 0.0 {
            return Err(NativeError::message(
                "shake damping must be finite and non-negative",
            ));
        }
        let Some((SceneVisualTarget::Spatial(StageRuntimeCommand::Shake { damping, .. }), _)) =
            context.scene_visuals.pending.get_mut(&handle.0)
        else {
            return Err(NativeError::message(
                "damping requires an uncommitted camera shake",
            ));
        };
        *damping = value;
        Ok(handle)
    }

    #[hks(name = "track", selector = "StageCameraBuilder", receiver, label = "View Track", fluent(group = "Camera", order = 10))]
    fn track(
        context: &mut StoryHostContext,
        handle: StageCameraTransitionHandle,
        #[hks(label = "View")] name: String,
    ) -> Result<StageCameraTransitionHandle, NativeError> {
        if name.trim().is_empty() {
            return Err(NativeError::message("stage view name must not be empty"));
        }
        let Some((
            SceneVisualTarget::Spatial(
                StageRuntimeCommand::Camera { view, .. },
            ),
            _,
        )) = context.scene_visuals.pending.get_mut(&handle.0)
        else {
            return Err(NativeError::message(
                "track requires an uncommitted stage camera transition",
            ));
        };
        *view = name;
        Ok(handle)
    }

    #[hks(name = "track", selector = "StageShakeBuilder", receiver, label = "View Track", fluent(group = "Camera", order = 10))]
    fn shake_track(context: &mut StoryHostContext, handle: StageShakeHandle, #[hks(label = "View")] name: String) -> Result<StageShakeHandle, NativeError> {
        if name.trim().is_empty() {
            return Err(NativeError::message("stage view name must not be empty"));
        }
        let Some((SceneVisualTarget::Spatial(StageRuntimeCommand::Shake { view, .. }), _)) =
            context.scene_visuals.pending.get_mut(&handle.0)
        else {
            return Err(NativeError::message("track requires an uncommitted stage shake"));
        };
        *view = name;
        Ok(handle)
    }

    #[hks(name = "showView", selector = "Stage", receiver, label = "Show View", fluent(group = "Views", order = 40))]
    fn show_view(
        context: &mut StoryHostContext,
        stage: Stage,
        #[hks(label = "View")] name: String,
    ) -> Result<StageViewTransitionHandle, NativeError> {
        context
            .scene_visuals
            .begin_as(SceneVisualTarget::Spatial(StageRuntimeCommand::View {
                id: stage.0,
                view: name,
                visible: true,
                animation: crate::script::animation::AnimationSpec::Linear(0.0, false),
            }))
    }

    #[hks(name = "hideView", selector = "Stage", receiver, label = "Hide View", fluent(group = "Views", order = 42))]
    fn hide_view(
        context: &mut StoryHostContext,
        stage: Stage,
        #[hks(label = "View")] name: String,
    ) -> Result<StageViewTransitionHandle, NativeError> {
        context
            .scene_visuals
            .begin_as(SceneVisualTarget::Spatial(StageRuntimeCommand::View {
                id: stage.0,
                view: name,
                visible: false,
                animation: crate::script::animation::AnimationSpec::Linear(0.0, false),
            }))
    }

    #[hks(name = "intrinsics.engine.placeActor", effect = control)]
    fn place(
        context: &mut StoryHostContext,
        stage: Stage,
        actor: ActorIdentity,
        anchor: String,
    ) -> Result<(), NativeError> {
        let actor = context
            .actors.actor_mut(actor.0)
            .map_err(|error| NativeError::message(error.to_string()))?
            .display_instance
            .clone();
        let operation = context.submit_operation(
            [StoryEffect::Spatial(StageRuntimeCommand::Place { id: stage.0, actor, anchor })],
            Value::Unit,
        )?;
        context.register_operation_kind(operation, 113)?;
        // Resolve anchor errors and IO before the script wrapper continues.
        context.await_operation(operation)
    }
}
