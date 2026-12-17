//! Typed authoring surfaces over the shared pending scene-command storage.
//!
//! Adapters have distinct runtime handle tags as well as compile-time types.
//! The modifier implementation stays in `api`, so validation and commit timing
//! do not diverge between show, transform, exit, and stage operations.
use crate::script::capabilities::scene_visuals::{PictureTransition, SceneTransitionHandle};
#[cfg(test)]
use crate::script::capabilities::scene_visuals::{SceneVisualTarget};
use crate::script::capabilities::StoryHostContext;
use hiraku_script::native::NativeRegistry;
use hiraku_script::native::RegistrationError;

macro_rules! builder {
    (
        $module:ident, $handle:ident, $name:tt, $tag:tt, $operation:ident, $operation_name:tt, $operation_tag:tt;
        target $target:pat =>
        $( $method:ident [ $public:tt $(, $effect:ident)? ] ( $( $arg:ident : $ty:ty ),* )
            -> $result:ty => $implementation:ident; )*
    ) => {
        #[derive(Clone, Copy, hiraku_script::HksHandle)]
        #[hks(name = $name, handle_type = $tag)]
        pub(crate) struct $handle(pub(crate) u64);

        #[derive(Clone, Copy, hiraku_script::HksHandle)]
        #[hks(name = $operation_name, handle_type = $operation_tag)]
        pub(crate) struct $operation(u64);

        impl From<SceneTransitionHandle> for $handle {
            fn from(handle: SceneTransitionHandle) -> Self { Self(handle.0) }
        }

        #[hiraku_script::hks_module(effect = effect)]
        mod $module {
            use crate::script::capabilities::scene_visuals::builders::{$handle, $operation};
            use crate::script::capabilities::scene_visuals::{SceneTransitionHandle, SceneVisualTarget, commit_transition};
            use crate::script::capabilities::StoryHostContext;
            use hiraku_script::native::NativeError;
            fn validate(context: &StoryHostContext, handle: $handle) -> Result<(), NativeError> {
                match context.scene_visuals.pending.get(&handle.0) {
                    Some(($target, _)) => Ok(()),
                    Some(_) => Err(NativeError::message(concat!($name, " handle does not match its pending operation kind"))),
                    None => Err(NativeError::message(concat!($name, " has already committed"))),
                }
            }


            #[hks(name = "commit", selector = $name, receiver, statement_commit)]
            fn commit(context: &mut StoryHostContext, handle: $handle) -> Result<$operation, NativeError> {
                validate(context, handle)?;
                let id = commit_transition(context, SceneTransitionHandle(handle.0))?;
                context.register_operation_kind(id, $operation_tag)?;
                Ok($operation(id))
            }

            #[hks(name = "await", selector = $name, receiver, effect = control)]
            fn await_builder(context: &mut StoryHostContext, handle: $handle) -> Result<(), NativeError> {
                let operation = commit(context, handle)?;
                await_operation(context, operation)
            }

            #[hks(name = "await", selector = $operation_name, receiver, effect = control)]
            fn await_operation(context: &mut StoryHostContext, operation: $operation) -> Result<(), NativeError> {
                context.validate_operation_kind(operation.0, $operation_tag)?;
                context.await_operation(operation.0)
            }

            #[hks(name = "cancel", selector = $operation_name, receiver, effect = control)]
            fn cancel(context: &mut StoryHostContext, operation: $operation) -> Result<(), NativeError> {
                context.validate_operation_kind(operation.0, $operation_tag)?;
                context.cancel_operation(operation.0)
            }

            $(
                #[hks(name = $public, selector = $name, receiver $(, effect = $effect)?)]
                fn $method(
                    context: &mut StoryHostContext,
                    handle: $handle,
                    $( $arg: $ty ),*
                ) -> Result<$result, NativeError> {
                    validate(context, handle)?;
                    crate::script::capabilities::scene_visuals::api::$implementation(context, SceneTransitionHandle(handle.0), $( $arg ),*)
                        .map(Into::into)
                }
            )*
        }
    };
}

builder! {
    picture_show, PictureShowHandle, "PictureShowBuilder", 10, PictureShowOperation, "PictureShowOperation", 100;
    target SceneVisualTarget::Picture(crate::scene::pictures::PictureCommand::Show { .. }) =>
    at["at"](position: crate::script::capabilities::geometry::Point) -> PictureShowHandle => picture_at;
    view["view"](view: crate::script::capabilities::scene_visuals::CameraScope) -> PictureShowHandle => picture_view;
    screen_space["screenSpace"]() -> PictureShowHandle => screen_space;
    frame["frame"](x: f64, y: f64, scale: f64, rotation: f64, layer: f64)
        -> PictureShowHandle => frame;
    layer["layer"](value: f64) -> PictureShowHandle => picture_layer;
    transition["transition"](mode: crate::script::capabilities::scene_visuals::PictureTransition) -> PictureShowHandle => picture_transition;
    dissolve["dissolve"](texture: String, softness: Option<f64>)
        -> PictureShowHandle => picture_dissolve;
    blur["blur"](radius: f64) -> PictureShowHandle => picture_blur;
    grayscale_gamma["grayscaleGamma"](red: f64, green: f64, blue: f64)
        -> PictureShowHandle => picture_grayscale_gamma;
    blend["blend"](mode: crate::script::capabilities::scene_visuals::BlendMode)
        -> PictureShowHandle => picture_blend;
    shader["shader"](effect: crate::script::capabilities::post_process::ShaderEffect)
        -> PictureShowHandle => picture_shader;
    size["size"](width: f64, height: f64) -> PictureShowHandle => picture_size;
    slice["slice"](left: f64, top: f64, right: f64, bottom: f64)
        -> PictureShowHandle => picture_slice;
    tint["tint"](red: i32, green: i32, blue: i32, alpha: i32)
        -> PictureShowHandle => picture_tint;
    x["x"](value: f64) -> PictureShowHandle => transform_x;
    y["y"](value: f64) -> PictureShowHandle => transform_y;
    scale["scale"](value: f64) -> PictureShowHandle => transform_scale;
    scale_axes["scaleAxes"](x: f64, y: f64) -> PictureShowHandle => transform_scale_axes;
    rotation["rotation"](value: f64) -> PictureShowHandle => transform_rotation;
    time["time"](duration: hiraku_script::ScriptDuration) -> PictureShowHandle => transition_time;
    easing["easing"](curve: crate::script::animation::Easing) -> PictureShowHandle => transition_easing;
}

builder! {
    picture_transform, PictureTransformHandle, "PictureTransformBuilder", 11, PictureTransformOperation, "PictureTransformOperation", 101;
    target SceneVisualTarget::Picture(crate::scene::pictures::PictureCommand::Transform { .. }) =>
    at["at"](position: crate::script::capabilities::geometry::Point) -> PictureTransformHandle => picture_at;
    x["x"](value: f64) -> PictureTransformHandle => transform_x;
    y["y"](value: f64) -> PictureTransformHandle => transform_y;
    scale["scale"](value: f64) -> PictureTransformHandle => transform_scale;
    scale_axes["scaleAxes"](x: f64, y: f64) -> PictureTransformHandle => transform_scale_axes;
    rotation["rotation"](value: f64) -> PictureTransformHandle => transform_rotation;
    time["time"](duration: hiraku_script::ScriptDuration) -> PictureTransformHandle => transition_time;
    easing["easing"](curve: crate::script::animation::Easing)
        -> PictureTransformHandle => transition_easing;
}

builder! {
    picture_hide, PictureHideHandle, "PictureHideBuilder", 12, PictureHideOperation, "PictureHideOperation", 102;
    target SceneVisualTarget::Picture(crate::scene::pictures::PictureCommand::Hide { .. }) =>
    to["to"](x: f64, y: f64) -> crate::script::capabilities::scene_visuals::PictureExitHandle => exit_to;
    time["time"](duration: hiraku_script::ScriptDuration) -> PictureHideHandle => transition_time;
    easing["easing"](curve: crate::script::animation::Easing) -> PictureHideHandle => transition_easing;
}

builder! {
    picture_exit, PictureExitHandle, "PictureExitBuilder", 13, PictureExitOperation, "PictureExitOperation", 103;
    target SceneVisualTarget::Picture(crate::scene::pictures::PictureCommand::Exit { .. }) =>
    time["time"](duration: hiraku_script::ScriptDuration) -> PictureExitHandle => transition_time;
    easing["easing"](curve: crate::script::animation::Easing)
        -> PictureExitHandle => transition_easing;
}

builder! {
    curtain, CurtainTransitionHandle, "CurtainBuilder", 14, CurtainOperation, "CurtainOperation", 104;
    target SceneVisualTarget::Curtain { .. } =>
    color["color"](red: i32, green: i32, blue: i32) -> CurtainTransitionHandle => color;
    dissolve["dissolve"](texture: String, softness: Option<f64>)
        -> CurtainTransitionHandle => dissolve;
    time["time"](duration: hiraku_script::ScriptDuration) -> CurtainTransitionHandle => transition_time;
}

builder! {
    composition_reveal, CompositionRevealHandle, "CompositionRevealBuilder", 25, CompositionRevealOperation, "CompositionRevealOperation", 116;
    target SceneVisualTarget::CompositionReveal { .. } =>
    dissolve["dissolve"](texture: String, softness: Option<f64>)
        -> CompositionRevealHandle => dissolve;
    time["time"](duration: hiraku_script::ScriptDuration) -> CompositionRevealHandle => transition_time;
    easing["easing"](curve: crate::script::animation::Easing) -> CompositionRevealHandle => composition_easing;
}

builder! {
    fade, FadeTransitionHandle, "SceneFadeBuilder", 15, SceneFadeOperation, "SceneFadeOperation", 105;
    target SceneVisualTarget::HideCharacters | SceneVisualTarget::Picture(crate::scene::pictures::PictureCommand::Blur { .. }) =>
    time["time"](duration: hiraku_script::ScriptDuration) -> FadeTransitionHandle => transition_time;
}

builder! {
    timed, TimedSceneTransitionHandle, "SceneTimedBuilder", 16, SceneTimedOperation, "SceneTimedOperation", 106;
    target SceneVisualTarget::Shake { .. } | SceneVisualTarget::Picture(crate::scene::pictures::PictureCommand::Oscillate { .. }) =>
    time["time"](duration: hiraku_script::ScriptDuration) -> TimedSceneTransitionHandle => transition_time;
}

builder! {
    effect, SceneEffectHandle, "SceneEffectBuilder", 17, SceneEffectOperation, "SceneEffectOperation", 107;
    target SceneVisualTarget::Effect(_)
        | SceneVisualTarget::Picture(
            crate::scene::pictures::PictureCommand::AnimateX { .. }
            | crate::scene::pictures::PictureCommand::PostProcess { .. }
            | crate::scene::pictures::PictureCommand::Blend { .. }
            | crate::scene::pictures::PictureCommand::Shader { .. }
        )
        | SceneVisualTarget::Spatial(
            crate::stage::StageRuntimeCommand::Effect { .. }
            | crate::stage::StageRuntimeCommand::LightColor { .. }
            | crate::stage::StageRuntimeCommand::Clip { .. }
            | crate::stage::StageRuntimeCommand::Close { .. }
        ) =>
}

builder! {
    stage_camera, StageCameraTransitionHandle, "StageCameraBuilder", 18, StageCameraOperation, "StageCameraOperation", 108;
    target SceneVisualTarget::Spatial(crate::stage::StageRuntimeCommand::Camera { .. }) =>
    time["time"](duration: hiraku_script::ScriptDuration) -> StageCameraTransitionHandle => transition_time;
    easing["easing"](curve: crate::script::animation::Easing)
        -> StageCameraTransitionHandle => transition_easing;
}

builder! {
    stage_view, StageViewTransitionHandle, "StageViewBuilder", 19, StageViewOperation, "StageViewOperation", 109;
    target SceneVisualTarget::Spatial(crate::stage::StageRuntimeCommand::View { .. }) =>
    time["time"](duration: hiraku_script::ScriptDuration) -> StageViewTransitionHandle => transition_time;
    easing["easing"](curve: crate::script::animation::Easing)
        -> StageViewTransitionHandle => transition_easing;
}

builder! {
    picture_tint, PictureTintHandle, "PictureTintBuilder", 20, PictureTintOperation, "PictureTintOperation", 110;
    target SceneVisualTarget::Picture(crate::scene::pictures::PictureCommand::Tint { .. }) =>
    time["time"](duration: hiraku_script::ScriptDuration) -> PictureTintHandle => transition_time;
    easing["easing"](curve: crate::script::animation::Easing)
        -> PictureTintHandle => transition_easing;
}

builder! {
    stage_animation, StageAnimationHandle, "StageAnimationBuilder", 21, StageAnimationOperation, "StageAnimationOperation", 111;
    target SceneVisualTarget::Spatial(crate::stage::StageRuntimeCommand::Play { .. }) =>
}

builder! {
    stage_shake, StageShakeHandle, "StageShakeBuilder", 22, StageShakeOperation, "StageShakeOperation", 112;
    target SceneVisualTarget::Spatial(crate::stage::StageRuntimeCommand::Shake { .. }) =>
    time["time"](duration: hiraku_script::ScriptDuration) -> StageShakeHandle => transition_time;
    easing["easing"](curve: crate::script::animation::Easing) -> StageShakeHandle => transition_easing;
}

builder! {
    scene_clip, ClipBuilderHandle, "SceneClipBuilder", 5, SceneClipOperation, "SceneClipOperation", 113;
    target SceneVisualTarget::Clip { .. } =>
}

builder! {
    delay, DelayHandle, "DelayBuilder", 24, DelayOperation, "DelayOperation", 115;
    target SceneVisualTarget::Delay { .. } =>
    time["time"](duration: hiraku_script::ScriptDuration) -> DelayHandle => transition_time;
    interruptible["interruptible"]() -> DelayHandle => delay_interruptible;
    unscaled["unscaled"]() -> DelayHandle => delay_unscaled;
}

pub(crate) fn register(
    registry: &mut NativeRegistry<StoryHostContext>,
) -> Result<(), RegistrationError> {
    PictureTransition::register_hks(registry)?;
    registry.removed_selector("PictureTransition", "crossfade", "use .fade")?;
    registry.removed_selector("PictureShowBuilder", "looping", "use .looped(enabled)")?;
    picture_show::register_hks(registry)?;
    picture_transform::register_hks(registry)?;
    picture_hide::register_hks(registry)?;
    picture_exit::register_hks(registry)?;
    curtain::register_hks(registry)?;
    composition_reveal::register_hks(registry)?;
    fade::register_hks(registry)?;
    timed::register_hks(registry)?;
    effect::register_hks(registry)?;
    stage_camera::register_hks(registry)?;
    stage_view::register_hks(registry)?;
    picture_tint::register_hks(registry)?;
    stage_animation::register_hks(registry)?;
    stage_shake::register_hks(registry)?;
    scene_clip::register_hks(registry)?;
    delay::register_hks(registry)?;
    for owner in ["PictureShowBuilder", "PictureTransformBuilder", "PictureHideBuilder", "PictureExitBuilder", "CurtainBuilder", "SceneFadeBuilder", "PictureTintBuilder", "SceneTimedBuilder"] {
        registry.removed_selector(owner, "fade", "use .time(duration); for picture replacement select .transition(.fade) separately")?;
        registry.removed_selector(owner, "fadeIn", "use .time(duration)")?;
        registry.removed_selector(owner, "fadeOut", "use .time(duration)")?;
    }
    registry.removed_function("sleep", "use delay().time(duration).await()")?;
    registry.removed_function("sleepOrAdvance", "use delay().interruptible().time(duration).await()")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use hiraku_script::{BuiltinCall, native::IntoHksValue};

    #[test]
    fn host_rejects_operation_tag_for_a_different_registered_kind() {
        let mut host = crate::script::capabilities::StoryNativeHost::new();
        let pending = host.context.scene_visuals.begin(SceneVisualTarget::Curtain {
            color: [0; 3], opacity: 1.0, mask: None, softness: 0.0,
        }).unwrap();
        let commit = host.registry.manifest().resolve_selector("CurtainBuilder", "commit").unwrap();
        let committed = host.call(&BuiltinCall {
            builtin: commit,
            receiver: Some(CurtainTransitionHandle(pending.0).into_hks_value()),
            arguments: vec![],
        }).unwrap();
        let crate::script::capabilities::StoryCallOutcome::Return(hiraku_script::Value::Handle { id: operation, .. }) = committed else {
            panic!("commit must return an operation handle");
        };
        let before = host.snapshot();
        for (owner, handle) in [
            ("PictureShowOperation", PictureShowOperation(operation).into_hks_value()),
            ("PictureTransformOperation", PictureTransformOperation(operation).into_hks_value()),
            ("PictureHideOperation", PictureHideOperation(operation).into_hks_value()),
            ("PictureExitOperation", PictureExitOperation(operation).into_hks_value()),
            ("SceneFadeOperation", SceneFadeOperation(operation).into_hks_value()),
            ("SceneTimedOperation", SceneTimedOperation(operation).into_hks_value()),
            ("SceneEffectOperation", SceneEffectOperation(operation).into_hks_value()),
            ("StageCameraOperation", StageCameraOperation(operation).into_hks_value()),
            ("StageViewOperation", StageViewOperation(operation).into_hks_value()),
            ("PictureTintOperation", PictureTintOperation(operation).into_hks_value()),
            ("StageAnimationOperation", StageAnimationOperation(operation).into_hks_value()),
            ("StageShakeOperation", StageShakeOperation(operation).into_hks_value()),
            ("SceneClipOperation", SceneClipOperation(operation).into_hks_value()),
            ("DelayOperation", DelayOperation(operation).into_hks_value()),
        ] {
            for method in ["await", "cancel"] {
                let builtin = host.registry.manifest().resolve_selector(owner, method).unwrap();
                assert!(host.call(&BuiltinCall {
                    builtin, receiver: Some(handle.clone()), arguments: vec![],
                }).is_err(), "{owner}.{method}");
                assert_eq!(host.snapshot(), before);
                assert!(host.context.operation_action.is_none());
            }
        }
        let mut submissions = host.drain_submissions();
        assert!(matches!(submissions.next(),
            Some(crate::script::capabilities::NativeSubmission::Operation(submission))
                if submission.id == operation));
        assert!(submissions.next().is_none(), "rejected handles must not publish work");
    }
}
