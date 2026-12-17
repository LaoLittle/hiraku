//! Value-based layer settings: evaluating a builder has no rendering side effects.
use super::{CameraScope, StoryHostContext, StoryEffect};
use crate::effect::catalog::CustomEffectState;
use crate::script::capabilities::scene_visuals::{SceneEffectHandle, SceneVisualTarget};
use crate::{effect::post_process::EffectParameters, script::story::CameraEffectScope};
use hiraku_script::native::{NativeError, NativeRegistry};
use hiraku_script::{
    Value,
    native::{FromHksValue, HksNativeType},
};

hiraku_script::hks_define! {
#[hks(effect = pure)]
#[derive(Clone, Copy)]
enum PostProcess {
    Settings(f64, f64, f64, f64, f64, f64),
}
impl PostProcess {
    #[getter]
    fn identity() -> PostProcess { Self::Settings(0.0, 0.0, 1.0, 0.0, 0.0, 0.0) }
}
}

hiraku_script::hks_define! {
#[hks(effect = pure)]
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ShaderEffect {
    None,
    Active(
        String,
        f64,
        bool, f64, f64, f64, f64,
        bool, f64, f64, f64, f64,
        bool, f64, f64, f64, f64,
    ),
}
impl ShaderEffect {
    #[getter]
    fn none() -> ShaderEffect { Self::None }

    fn named(id: String) -> Result<ShaderEffect, NativeError> {
        if id.trim().is_empty() {
            return Err(NativeError::message("shader effect name must not be empty"));
        }
        Ok(Self::Active(
            id,
            1.0,
            false, 0.0, 0.0, 0.0, 0.0,
            false, 0.0, 0.0, 0.0, 0.0,
            false, 0.0, 0.0, 0.0, 0.0,
        ))
    }
}
}

#[hiraku_script::hks_module(effect = pure)]
mod modifiers {
    use crate::script::capabilities::post_process::{NativeError, PostProcess, StoryHostContext, Value, modify};
    #[hks(
        selector = "PostProcess",
        receiver = "PostProcess",
        result = "PostProcess"
    )]
    fn blur(
        context: &mut StoryHostContext,
        effect: Value,
        radius: f64,
    ) -> Result<Value, NativeError> {
        let _ = context;
        if !radius.is_finite() || !(0.0..=128.0).contains(&radius) {
            return Err(NativeError::message(
                "blur radius must be in 0..=128 texture pixels",
            ));
        }
        modify(
            effect,
            |PostProcess::Settings(_, exposure, saturation, r, g, b)| {
                PostProcess::Settings(radius, exposure, saturation, r, g, b)
            },
        )
    }

    #[hks(
        selector = "PostProcess",
        receiver = "PostProcess",
        result = "PostProcess"
    )]
    fn exposure(
        context: &mut StoryHostContext,
        effect: Value,
        stops: f64,
    ) -> Result<Value, NativeError> {
        let _ = context;
        if !stops.is_finite() || !(-16.0..=16.0).contains(&stops) {
            return Err(NativeError::message("exposure must be in -16..=16 stops"));
        }
        modify(
            effect,
            |PostProcess::Settings(blur, _, saturation, r, g, b)| {
                PostProcess::Settings(blur, stops, saturation, r, g, b)
            },
        )
    }

    #[hks(
        selector = "PostProcess",
        receiver = "PostProcess",
        result = "PostProcess"
    )]
    fn saturation(
        context: &mut StoryHostContext,
        effect: Value,
        value: f64,
    ) -> Result<Value, NativeError> {
        let _ = context;
        if !value.is_finite() || !(0.0..=8.0).contains(&value) {
            return Err(NativeError::message("saturation must be in 0..=8"));
        }
        modify(
            effect,
            |PostProcess::Settings(blur, exposure, _, r, g, b)| {
                PostProcess::Settings(blur, exposure, value, r, g, b)
            },
        )
    }

    #[hks(
        name = "grayscaleGamma",
        selector = "PostProcess",
        receiver = "PostProcess",
        result = "PostProcess"
    )]
    fn grayscale_gamma(
        context: &mut StoryHostContext,
        effect: Value,
        red: f64,
        green: f64,
        blue: f64,
    ) -> Result<Value, NativeError> {
        let _ = context;
        if [red, green, blue]
            .into_iter()
            .any(|v| !v.is_finite() || v <= 0.0 || v > 16.0)
        {
            return Err(NativeError::message("grayscale gamma must be in 0..=16"));
        }
        modify(
            effect,
            |PostProcess::Settings(blur, exposure, saturation, _, _, _)| {
                PostProcess::Settings(blur, exposure, saturation, red, green, blue)
            },
        )
    }
}

fn modify(
    value: Value,
    update: impl FnOnce(PostProcess) -> PostProcess,
) -> Result<Value, NativeError> {
    let effect = PostProcess::from_hks_value(&value)?;
    let Value::Typed { type_id, .. } = value else {
        return Err(NativeError::TypeMismatch("PostProcess"));
    };
    Ok(update(effect).into_hks_typed(type_id))
}

#[hiraku_script::hks_module(effect = pure)]
mod shader_modifiers {
    use crate::script::capabilities::post_process::{
        NativeError, ShaderEffect, StoryHostContext, Value, modify_shader,
    };

    #[hks(
        selector = "ShaderEffect",
        receiver = "ShaderEffect",
        result = "ShaderEffect"
    )]
    fn strength(
        context: &mut StoryHostContext,
        effect: Value,
        value: f64,
    ) -> Result<Value, NativeError> {
        let _ = context;
        if !value.is_finite() || !(0.0..=1.0).contains(&value) {
            return Err(NativeError::message("shader strength must be in 0..=1"));
        }
        modify_shader(effect, |current| match current {
            ShaderEffect::None => Err(NativeError::message("strength requires ShaderEffect.named(...)")),
            ShaderEffect::Active(
                id, _, hp0, a0, a1, a2, a3, hp1, b0, b1, b2, b3, hp2, c0, c1, c2, c3,
            ) => Ok(ShaderEffect::Active(
                id, value, hp0, a0, a1, a2, a3, hp1, b0, b1, b2, b3, hp2, c0, c1, c2, c3,
            )),
        })
    }

    #[hks(
        selector = "ShaderEffect",
        receiver = "ShaderEffect",
        result = "ShaderEffect"
    )]
    fn p0(
        context: &mut StoryHostContext,
        effect: Value,
        x: f64,
        y: f64,
        z: f64,
        w: f64,
    ) -> Result<Value, NativeError> {
        let _ = context;
        if ![x, y, z, w].into_iter().all(f64::is_finite) {
            return Err(NativeError::message("shader parameters must be finite"));
        }
        modify_shader(effect, |current| match current {
            ShaderEffect::None => Err(NativeError::message("p0 requires ShaderEffect.named(...)")),
            ShaderEffect::Active(
                id, s, _, _, _, _, _, hp1, b0, b1, b2, b3, hp2, c0, c1, c2, c3,
            ) => Ok(ShaderEffect::Active(
                id, s, true, x, y, z, w, hp1, b0, b1, b2, b3, hp2, c0, c1, c2, c3,
            )),
        })
    }

    #[hks(
        selector = "ShaderEffect",
        receiver = "ShaderEffect",
        result = "ShaderEffect"
    )]
    fn p1(
        context: &mut StoryHostContext,
        effect: Value,
        x: f64,
        y: f64,
        z: f64,
        w: f64,
    ) -> Result<Value, NativeError> {
        let _ = context;
        if ![x, y, z, w].into_iter().all(f64::is_finite) {
            return Err(NativeError::message("shader parameters must be finite"));
        }
        modify_shader(effect, |current| match current {
            ShaderEffect::None => Err(NativeError::message("p1 requires ShaderEffect.named(...)")),
            ShaderEffect::Active(
                id, s, hp0, a0, a1, a2, a3, _, _, _, _, _, hp2, c0, c1, c2, c3,
            ) => Ok(ShaderEffect::Active(
                id, s, hp0, a0, a1, a2, a3, true, x, y, z, w, hp2, c0, c1, c2, c3,
            )),
        })
    }

    #[hks(
        selector = "ShaderEffect",
        receiver = "ShaderEffect",
        result = "ShaderEffect"
    )]
    fn p2(
        context: &mut StoryHostContext,
        effect: Value,
        x: f64,
        y: f64,
        z: f64,
        w: f64,
    ) -> Result<Value, NativeError> {
        let _ = context;
        if ![x, y, z, w].into_iter().all(f64::is_finite) {
            return Err(NativeError::message("shader parameters must be finite"));
        }
        modify_shader(effect, |current| match current {
            ShaderEffect::None => Err(NativeError::message("p2 requires ShaderEffect.named(...)")),
            ShaderEffect::Active(
                id, s, hp0, a0, a1, a2, a3, hp1, b0, b1, b2, b3, _, _, _, _, _,
            ) => Ok(ShaderEffect::Active(
                id, s, hp0, a0, a1, a2, a3, hp1, b0, b1, b2, b3, true, x, y, z, w,
            )),
        })
    }
}

fn modify_shader(
    value: Value,
    update: impl FnOnce(ShaderEffect) -> Result<ShaderEffect, NativeError>,
) -> Result<Value, NativeError> {
    let effect = ShaderEffect::from_hks_value(&value)?;
    let Value::Typed { type_id, .. } = value else {
        return Err(NativeError::TypeMismatch("ShaderEffect"));
    };
    Ok(update(effect)?.into_hks_typed(type_id))
}

pub(crate) fn register(registry: &mut NativeRegistry<StoryHostContext>) {
    PostProcess::register_hks(registry).expect("post-process type registration must be consistent");
    modifiers::register_hks(registry).expect("post-process modifiers must be consistent");
    ShaderEffect::register_hks(registry).expect("shader effect type registration must be consistent");
    shader_modifiers::register_hks(registry).expect("shader effect modifiers must be consistent");
    api::register_hks(registry).expect("post-process API registration must be consistent");
}

#[hiraku_script::hks_module("scene", effect = effect)]
mod api {
    use crate::script::capabilities::post_process::{CameraEffectScope, CameraScope, NativeError, PostProcess, SceneEffectHandle, SceneVisualTarget, ShaderEffect, StoryEffect, StoryHostContext};

    #[hks(name = "postProcess")]
    fn post_process(
        context: &mut StoryHostContext,
        scope: CameraScope,
        effect: PostProcess,
    ) -> Result<SceneEffectHandle, NativeError> {
        let scope = match scope {
            CameraScope::Background => CameraEffectScope::Background,
            CameraScope::Scene => CameraEffectScope::World,
            CameraScope::Ui => CameraEffectScope::Ui,
            CameraScope::Canvas => CameraEffectScope::Canvas,
        };
        context.scene_visuals.begin_as(SceneVisualTarget::Effect(StoryEffect::PostProcess {
            scope,
            parameters: effect.parameters(),
        }))
    }

    #[hks(name = "postProcessPicture")]
    fn picture(
        context: &mut StoryHostContext,
        id: String,
        effect: PostProcess,
    ) -> Result<SceneEffectHandle, NativeError> {
        if id.trim().is_empty() {
            return Err(NativeError::message("picture identity must not be empty"));
        }
        context.scene_visuals.begin_as(SceneVisualTarget::Picture(
            crate::scene::pictures::PictureCommand::PostProcess {
                id,
                parameters: effect.parameters(),
            },
        ))
    }

    /// Attach or clear a project-authored `.effect.hson`/`.wesl` shader on a layer scope.
    #[hks(name = "shader")]
    fn layer_shader(
        context: &mut StoryHostContext,
        scope: CameraScope,
        effect: ShaderEffect,
    ) -> Result<SceneEffectHandle, NativeError> {
        let scope = match scope {
            CameraScope::Background => CameraEffectScope::Background,
            CameraScope::Scene => CameraEffectScope::World,
            CameraScope::Ui => CameraEffectScope::Ui,
            CameraScope::Canvas => CameraEffectScope::Canvas,
        };
        context.scene_visuals.begin_as(SceneVisualTarget::Effect(StoryEffect::LayerShader {
            scope,
            effect: effect.state()?,
        }))
    }

    /// Attach or clear a project-authored `.effect.hson`/`.wesl` shader on a shown picture.
    #[hks(name = "shaderPicture")]
    fn picture_shader(
        context: &mut StoryHostContext,
        id: String,
        effect: ShaderEffect,
    ) -> Result<SceneEffectHandle, NativeError> {
        if id.trim().is_empty() {
            return Err(NativeError::message("picture identity must not be empty"));
        }
        context.scene_visuals.begin_as(SceneVisualTarget::Picture(
            crate::scene::pictures::PictureCommand::Shader {
                id,
                effect: effect.state()?,
            },
        ))
    }
}

impl ShaderEffect {
    pub(crate) fn state(self) -> Result<Option<CustomEffectState>, NativeError> {
        match self {
            Self::None => Ok(None),
            Self::Active(
                id, strength, hp0, a0, a1, a2, a3, hp1, b0, b1, b2, b3, hp2, c0, c1, c2, c3,
            ) => {
                let state = CustomEffectState {
                    id,
                    p0: hp0.then_some([a0 as f32, a1 as f32, a2 as f32, a3 as f32]),
                    p1: hp1.then_some([b0 as f32, b1 as f32, b2 as f32, b3 as f32]),
                    p2: hp2.then_some([c0 as f32, c1 as f32, c2 as f32, c3 as f32]),
                    strength: strength as f32,
                    elapsed: 0.0,
                };
                state.validate().map_err(NativeError::message)?;
                Ok(Some(state))
            }
        }
    }
}

impl PostProcess {
    fn parameters(self) -> EffectParameters {
        let Self::Settings(blur, exposure, saturation, red, green, blue) = self;
        EffectParameters {
            blur_radius: blur as f32,
            exposure: exposure as f32,
            saturation: saturation as f32,
            grayscale_gamma: if red > 0.0 {
                bevy::prelude::Vec4::new(red as f32, green as f32, blue as f32, 1.0)
            } else {
                bevy::prelude::Vec4::ZERO
            },
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::world_sprite::PictureBlendMode;
    use crate::scene::pictures::PictureCommand;
    use crate::script::capabilities::compile_story_bytecode;
    use crate::script::story::{StoryRuntime, StoryRuntimeEvent};

    fn next_effect(runtime: &mut StoryRuntime) -> StoryEffect {
        for _ in 0..100 {
            if let Some(ev) = runtime.step().expect("step") {
                match ev {
                    StoryRuntimeEvent::TaskEffect { effect, instance, .. } => {
                        runtime.complete_task_effect(instance).expect("complete");
                        return effect;
                    }
                    StoryRuntimeEvent::Effect(effect) => return effect,
                    other => panic!("unexpected event: {other:?}"),
                }
            }
        }
        panic!("expected effect");
    }

    #[test]
    fn shader_effect_and_blend_mode_scripts_compile_and_emit_expected_effects() {
        let code = compile_story_bytecode(
            "shader_fx.hks",
            r#"
            let ripple: ShaderEffect = .named("ripple")
            scene.shader(.scene, ripple.strength(0.75).p0(0.5, 0.5, 0.02, 24.0))
            scene.shader(.scene, .none)
            let bloom: ShaderEffect = .named("bloom")
            scene.picture("glow", "fx/flare").blend(.add).shader(bloom.p0(0.6, 1.0, 8.0, 0.2))
            scene.blendPicture("glow", .multiply)
            scene.shaderPicture("glow", .none)
        "#,
        )
        .expect("shader and blend script compiles");
        let mut runtime = StoryRuntime::new(code).expect("runtime");

        match next_effect(&mut runtime) {
            StoryEffect::LayerShader {
                scope: CameraEffectScope::World,
                effect: Some(state),
            } => {
                assert_eq!(state.id, "ripple");
                assert_eq!(state.strength, 0.75);
                assert_eq!(state.p0, Some([0.5, 0.5, 0.02, 24.0]));
                assert_eq!(state.p1, None);
            }
            other => panic!("expected layer shader, got {other:?}"),
        }

        assert!(matches!(
            next_effect(&mut runtime),
            StoryEffect::LayerShader {
                scope: CameraEffectScope::World,
                effect: None,
            }
        ));

        match next_effect(&mut runtime) {
            StoryEffect::Picture(PictureCommand::Show {
                id,
                blend_mode,
                shader: Some(state),
                ..
            }) => {
                assert_eq!(id, "glow");
                assert_eq!(blend_mode, PictureBlendMode::Add);
                assert_eq!(state.id, "bloom");
                assert_eq!(state.p0, Some([0.6, 1.0, 8.0, 0.2]));
            }
            other => panic!("expected picture show with blend + shader, got {other:?}"),
        }

        assert!(matches!(
            next_effect(&mut runtime),
            StoryEffect::Picture(PictureCommand::Blend {
                id,
                mode: PictureBlendMode::Multiply,
            }) if id == "glow"
        ));

        assert!(matches!(
            next_effect(&mut runtime),
            StoryEffect::Picture(PictureCommand::Shader {
                id,
                effect: None,
            }) if id == "glow"
        ));
    }
}
