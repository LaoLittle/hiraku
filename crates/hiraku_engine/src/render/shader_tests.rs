//! Exercise WESL linking without a window or a GPU. The vertex interfaces are
//! fixtures; rendering integration remains the embedding application's test.
use bevy::shader::{ShaderCache, ShaderCacheSource, ShaderDefVal};

#[test]
fn native_ui_sampling_links_against_bevys_real_shader_interfaces() {
    use bevy::prelude::*;
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()))
        .init_asset::<Shader>()
        .init_asset_loader::<bevy::shader::ShaderLoader>()
        .init_asset::<Image>()
        .init_asset::<TextureAtlasLayout>()
        .add_plugins((
            bevy::ui_render::UiRenderPlugin,
            bevy::ui_render::ui_texture_slice_pipeline::UiTextureSlicerPlugin,
        ));
    let server = app.world().resource::<AssetServer>();
    let handles: Vec<Handle<Shader>> = [
        "embedded://bevy_ui_render/ui.wesl",
        "embedded://bevy_ui_render/ui_texture_slice.wesl",
    ]
    .into_iter()
    .map(|path| server.load(path))
    .collect();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        app.update();
        if handles
            .iter()
            .all(|h| app.world().resource::<Assets<Shader>>().contains(h))
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "embedded Bevy shaders did not load"
        );
        std::thread::yield_now();
    }
    let mut cache = ShaderCache::new((), |_, source, _| match source {
        ShaderCacheSource::Wgsl(source) => Ok(source),
        _ => panic!("expected WGSL"),
    });
    for handle in handles {
        cache.set_shader(
            handle.id(),
            app.world()
                .resource::<Assets<Shader>>()
                .get(&handle)
                .expect("shader")
                .clone(),
        );
    }
    let id = |n| AssetId::Uuid {
        uuid: uuid::Uuid::from_u128(n),
    };
    cache.set_shader(
        id(1),
        Shader::from_wesl(
            "struct View { clip_from_world: mat4x4<f32>, };",
            "embedded://bevy_render/view.wesl",
        ),
    );
    cache.set_shader(
        id(2),
        Shader::from_wesl(
            "struct Globals { time: f32, };",
            "embedded://bevy_render/globals.wesl",
        ),
    );
    cache.set_shader(
        id(3),
        Shader::from_wesl(
            include_str!("../../../hiraku_sprite3d/src/sampling.wesl"),
            "embedded://hiraku_sprite3d/sampling.wesl",
        ),
    );
    for (index, (name, source)) in [
        ("color_ui", include_str!("shaders/color_ui.wesl")),
        (
            "color_ui_slice",
            include_str!("shaders/color_ui_slice.wesl"),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        cache.set_shader(
            id(10),
            Shader::from_wesl(source, format!("embedded://fixture/{name}.wesl")),
        );
        for mode in 0..=8 {
            for aa in [false, true] {
                for srgb_blend in [None, Some(false), Some(true)] {
                    let mut defs = vec![
                        ShaderDefVal::UInt("COLOR_SAMPLING".into(), mode),
                        ShaderDefVal::Bool("ANTI_ALIAS".into(), aa),
                    ];
                    if let Some(flag) = srgb_blend {
                        defs.push(ShaderDefVal::Bool("SRGB_BLEND_SPACE".into(), flag));
                    }
                    cache
                        .get(index, id(10), &defs)
                        .unwrap_or_else(|error| panic!("{name}, mode {mode}, srgb={srgb_blend:?}: {error}"));
                }
            }
        }
    }
}

#[test]
fn embedded_wesl_modules_link_for_material_variants() {
    use bevy::prelude::*;
    // Use the production plugin's asset registration. Do not manually inject
    // these modules into the cache: that hid unloaded library dependencies.
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()))
        .init_asset::<Shader>()
        .init_asset_loader::<bevy::shader::ShaderLoader>()
        .init_asset::<Image>()
        .add_plugins(crate::effect::post_process::PostProcessPlugin);
    let required = ["input", "material", "fullscreen"];
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        app.update();
        let shaders = app.world().resource::<Assets<Shader>>();
        if required.iter().all(|name| {
            shaders.iter().any(|(_, shader)| {
                shader.path == format!("embedded://hiraku_engine/effect/shaders/{name}.wesl")
            })
        }) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "effect plugin did not load its shader libraries"
        );
        std::thread::yield_now();
    }
    let mut cache = ShaderCache::new((), |_, source, _| match source {
        ShaderCacheSource::Wgsl(source) => {
            let module = naga::front::wgsl::parse_str(&source)
                .unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)));
            Ok(source)
        }
        _ => panic!("expected linked WGSL"),
    });
    let id = |n| AssetId::Uuid {
        uuid: uuid::Uuid::from_u128(n),
    };
    for (id, shader) in app.world().resource::<Assets<Shader>>().iter() {
        cache.set_shader(id, shader.clone());
    }
    cache.set_shader(
        id(3),
        Shader::from_wesl(
            include_str!("../../../hiraku_sprite3d/src/sampling.wesl"),
            "embedded://hiraku_sprite3d/sampling.wesl",
        ),
    );
    cache.set_shader(id(1), Shader::from_wesl(
        "struct VertexOutput { @builtin(position) position: vec4<f32>, @location(0) world_position: vec4<f32>, @location(1) world_normal: vec3<f32>, @location(2) uv: vec2<f32>, };",
        "embedded://bevy_pbr/render/forward_io.wesl"));
    cache.set_shader(id(2), Shader::from_wesl(
        "struct UiVertexOutput { @builtin(position) position: vec4<f32>, @location(0) uv: vec2<f32>, @location(1) color: vec4<f32>, };",
        "embedded://bevy_ui_render/ui_vertex_output.wesl"));
    for (index, (name, source)) in [
        ("standard", include_str!("../effect/shaders/standard.wesl")),
        ("alpha_mask", include_str!("shaders/alpha_mask.wesl")),
        ("multiply", include_str!("shaders/multiply.wesl")),
        ("ui_quad", include_str!("shaders/ui_quad.wesl")),
        (
            "rule_transition",
            include_str!("../effect/shaders/rule_transition_2d.wesl"),
        ),
        (
            "custom_screen",
            include_str!("../effect/shaders/custom_screen_effect.wesl"),
        ),
        ("blur", include_str!("../effect/shaders/blur.wesl")),
        (
            "composition_crossfade",
            include_str!("../effect/shaders/composition_crossfade.wesl"),
        ),
        (
            "stage_composition",
            include_str!("../effect/shaders/stage_composition.wesl"),
        ),
        (
            "sprite3d",
            include_str!("../../../hiraku_sprite3d/src/sprite3d.wesl"),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let shader = id(index as u128 + 10);
        cache.set_shader(
            shader,
            Shader::from_wesl(source, format!("embedded://fixture/{name}.wesl")),
        );
        for (material, multiply, stage) in [
            (false, false, 0),
            (false, false, 1),
            (false, false, 2),
            (false, false, 3),
            (true, false, 0),
            (true, true, 0),
        ] {
            for srgb_blend in [false, true] {
                let linked = cache
                    .get(
                        index,
                        shader,
                        &[
                            ShaderDefVal::UInt("MATERIAL_BIND_GROUP".into(), 3),
                            ShaderDefVal::UInt("EFFECT_STAGE".into(), stage),
                            ShaderDefVal::Bool("MASK_MULTIPLY".into(), multiply),
                            ShaderDefVal::Bool("HIRAKU_MATERIAL".into(), material),
                            ShaderDefVal::Bool("HIRAKU_SRGB_BLEND".into(), srgb_blend),
                            ShaderDefVal::UInt(
                                "EFFECT_BINDING_GROUP".into(),
                                if material { 3 } else { 0 },
                            ),
                        ],
                    )
                    .unwrap_or_else(|error| panic!("{name} (srgb_blend={srgb_blend}): {error}"));
                if name == "standard" && material {
                    let module = naga::front::wgsl::parse_str(&linked).expect("material WGSL");
                    for (_, function) in module.functions.iter() {
                        for (_, expression) in function.expressions.iter() {
                            if let naga::Expression::ImageSample { level, .. } = expression {
                                assert!(
                                    matches!(level, naga::SampleLevel::Exact(_)),
                                    "material samples must not require implicit derivatives after per-pixel branches"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    // One unchanged third-party entry, no knowledge of blur, scopes or bindings.
    // The same shader handle is specialized for every layer and material.
    let source = r#"
        import constants::EFFECT_BINDING_GROUP;
        import hiraku::render::{VertexOutput, FragmentOutput, source, sampleColor, finish};
        struct InvertUniform { strength: f32, }
        @group(EFFECT_BINDING_GROUP) @binding(7) var<uniform> settings: InvertUniform;
        @fragment
        fn fragment(input: VertexOutput) -> FragmentOutput {
            let surface = source(input);
            let color = sampleColor(surface, surface.uv);
            return finish(input, vec4<f32>(mix(color.rgb, vec3<f32>(1.0) - color.rgb, settings.strength), color.a));
        }
    "#;
    let custom_uniform_source = r#"
        import constants::EFFECT_BINDING_GROUP;
        import hiraku::render::{VertexOutput, FragmentOutput, source, sampleColor, texelSize, finish};
        struct CustomRippleUniform {
            timing: vec4<f32>,
            center: vec2<f32>,
            amp: f32,
            freq: f32,
        }
        @group(EFFECT_BINDING_GROUP) @binding(7) var<uniform> fx: CustomRippleUniform;
        @fragment
        fn fragment(input: VertexOutput) -> FragmentOutput {
            let surface = source(input);
            let delta = surface.uv - fx.center;
            let wave = sin(length(delta) * fx.freq - fx.timing.x) * fx.amp;
            let c = sampleColor(surface, surface.uv + texelSize() * wave);
            return finish(input, vec4<f32>(mix(c.rgb, vec3<f32>(1.0) - c.rgb, clamp(fx.timing.y, 0.0, 1.0)), c.a));
        }
    "#;
    let custom_program = crate::EffectShader::from_wesl(
        &mut app.world_mut().resource_mut::<Assets<Shader>>(),
        custom_uniform_source,
    );
    let program = crate::EffectShader::from_wesl(
        &mut app.world_mut().resource_mut::<Assets<Shader>>(),
        source,
    );
    for (id, shader) in app.world().resource::<Assets<Shader>>().iter() {
        cache.set_shader(id, shader.clone());
    }
    for material in [true, false] {
        for stage in 0..4 {
            let linked = cache
                .get(
                    200 + stage as usize,
                    custom_program.source().id(),
                    &[
                        ShaderDefVal::UInt("MATERIAL_BIND_GROUP".into(), 3),
                        ShaderDefVal::UInt("EFFECT_STAGE".into(), stage),
                        ShaderDefVal::Bool("HIRAKU_MATERIAL".into(), material),
                        ShaderDefVal::UInt(
                            "EFFECT_BINDING_GROUP".into(),
                            if material { 3 } else { 0 },
                        ),
                    ],
                )
                .expect("custom uniform shader must link and validate for every target");
            let module = naga::front::wgsl::parse_str(&linked).expect("validated custom WGSL");
            assert_eq!(module.entry_points.len(), 1);
        }
    }
    assert_eq!(
        app.world()
            .resource::<Assets<Shader>>()
            .get(program.source())
            .expect("author shader")
            .source
            .as_str(),
        source
    );
    for material in [true, false] {
        for stage in 0..4 {
            let linked = cache
                .get(
                    100 + stage as usize,
                    program.source().id(),
                    &[
                        ShaderDefVal::UInt("MATERIAL_BIND_GROUP".into(), 3),
                        ShaderDefVal::UInt("EFFECT_STAGE".into(), stage),
                        ShaderDefVal::Bool("HIRAKU_MATERIAL".into(), material),
                        ShaderDefVal::UInt(
                            "EFFECT_BINDING_GROUP".into(),
                            if material { 3 } else { 0 },
                        ),
                    ],
                )
                .expect("author fragment must link and validate for every target");
            let module = naga::front::wgsl::parse_str(&linked).expect("validated WGSL");
            assert_eq!(module.entry_points.len(), 1, "no generated entry points");
            assert_eq!(module.entry_points[0].stage, naga::ShaderStage::Fragment);
            let expected_group = if material { 3 } else { 0 };
            for (_, variable) in module.global_variables.iter() {
                if let Some(binding) = &variable.binding {
                    assert_eq!(
                        binding.group, expected_group,
                        "target bindings must not leak between specializations"
                    );
                }
            }
        }
    }
}

#[test]
fn yuv420_srgb_shader_links_and_validates_all_video_variants() {
    use bevy::prelude::*;

    let mut cache = ShaderCache::new((), |_, source, _| match source {
        ShaderCacheSource::Wgsl(source) => {
            let module = naga::front::wgsl::parse_str(&source)
                .unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)));
            Ok(source)
        }
        _ => panic!("expected linked WGSL"),
    });
    let id = |n| AssetId::Uuid {
        uuid: uuid::Uuid::from_u128(n),
    };
    cache.set_shader(
        id(1),
        Shader::from_wesl(
            "struct VertexOutput { @builtin(position) position: vec4<f32>, @location(0) world_position: vec4<f32>, @location(1) world_normal: vec3<f32>, @location(2) uv: vec2<f32>, };",
            "embedded://bevy_pbr/render/forward_io.wesl",
        ),
    );
    cache.set_shader(
        id(2),
        Shader::from_wesl(
            "struct UiVertexOutput { @builtin(position) position: vec4<f32>, @location(0) uv: vec2<f32>, @location(1) color: vec4<f32>, };",
            "embedded://bevy_ui_render/ui_vertex_output.wesl",
        ),
    );
    cache.set_shader(
        id(3),
        Shader::from_wesl(
            include_str!("../../../hiraku_sprite3d/src/sampling.wesl"),
            "embedded://hiraku_sprite3d/sampling.wesl",
        ),
    );
    let yuv_shader = id(10);
    cache.set_shader(
        yuv_shader,
        Shader::from_wesl(
            include_str!("shaders/yuv420_srgb.wesl"),
            "embedded://hiraku_engine/render/shaders/yuv420_srgb.wesl",
        ),
    );

    let mut index = 0usize;
    for world_video in [false, true] {
        for format_def in ["FORMAT_I420", "FORMAT_NV12", "FORMAT_RGBA"] {
            for alpha_def in [None, Some("ALPHA_VERTICAL"), Some("ALPHA_HORIZONTAL")] {
                for transfer_def in [
                    None,
                    Some("TRANSFER_LINEAR"),
                    Some("TRANSFER_SRGB"),
                    Some("TRANSFER_GAMMA_22"),
                    Some("TRANSFER_GAMMA_28"),
                    Some("TRANSFER_PQ"),
                    Some("TRANSFER_HLG"),
                ] {
                    let mut defs = vec![
                        ShaderDefVal::UInt("MATERIAL_BIND_GROUP".into(), 3),
                        ShaderDefVal::Bool("WORLD_VIDEO".into(), world_video),
                        ShaderDefVal::Bool(format_def.into(), true),
                    ];
                    // FORMAT_RGBA binds texture 0 through FORMAT_I420 in hiraku_video::Yuv420Material::specialize.
                    if format_def == "FORMAT_RGBA" {
                        defs.push(ShaderDefVal::Bool("FORMAT_I420".into(), true));
                    }
                    if let Some(alpha) = alpha_def {
                        defs.push(ShaderDefVal::Bool(alpha.into(), true));
                    }
                    if let Some(transfer) = transfer_def {
                        defs.push(ShaderDefVal::Bool(transfer.into(), true));
                    }
                    cache
                        .get(index, yuv_shader, &defs)
                        .unwrap_or_else(|error| {
                            panic!(
                                "yuv420_srgb (world={world_video}, fmt={format_def}, alpha={alpha_def:?}, transfer={transfer_def:?}): {error}"
                            )
                        });
                    index += 1;
                }
            }
        }
    }
}

#[test]
fn custom_ui_quad_shader_links_pointer_and_custom_uniform_together() {
    use bevy::prelude::*;

    let mut cache = ShaderCache::new((), |_, source, _| match source {
        ShaderCacheSource::Wgsl(source) => {
            let module = naga::front::wgsl::parse_str(&source)
                .unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)));
            Ok(source)
        }
        _ => panic!("expected linked WGSL"),
    });
    let id = |n| AssetId::Uuid {
        uuid: uuid::Uuid::from_u128(n),
    };
    cache.set_shader(
        id(1),
        Shader::from_wesl(
            "struct UiVertexOutput { @builtin(position) position: vec4<f32>, @location(0) uv: vec2<f32>, @location(1) color: vec4<f32>, };",
            "embedded://bevy_ui_render/ui_vertex_output.wesl",
        ),
    );
    let custom_ui_shader = id(2);
    let source = r#"
        import bevy_ui_render::ui_vertex_output::UiVertexOutput;

        struct CustomUiParams {
            radius: f32,
            intensity: f32,
        }

        @group(1) @binding(0) var<uniform> tint: vec4<f32>;
        @group(1) @binding(3) var source: texture_2d<f32>;
        @group(1) @binding(4) var source_sampler: sampler;
        @group(1) @binding(5) var<uniform> parameters: vec4<f32>;
        @group(1) @binding(6) var<uniform> clock: vec4<f32>;
        @group(1) @binding(10) var<uniform> custom: CustomUiParams;
        @group(1) @binding(11) var<uniform> pointer: vec4<f32>;
        @group(1) @binding(14) var<uniform> image_uv_rect: vec4<f32>;
        @group(1) @binding(15) var<uniform> sampling: vec4<u32>;

        @fragment
        fn main(in: UiVertexOutput) -> @location(0) vec4<f32> {
            let tex_uv = mix(image_uv_rect.xy, image_uv_rect.zw, in.uv);
            let base = textureSample(source, source_sampler, tex_uv) * tint;
            let inside = pointer.w;
            let dist = length(in.uv - pointer.xy);
            let glow = smoothstep(max(custom.radius, 0.001), 0.0, dist) * custom.intensity * inside;
            let press_boost = mix(1.0, 1.5, pointer.z);
            let pulse = 0.5 + 0.5 * sin(clock.x + parameters.x + f32(sampling.x) * 0.0);
            return vec4<f32>(base.rgb + vec3<f32>(glow * press_boost * pulse), base.a);
        }
    "#;
    cache.set_shader(
        custom_ui_shader,
        Shader::from_wesl(source, "embedded://fixture/custom_ui_pointer.wesl"),
    );

    let linked = cache
        .get(0, custom_ui_shader, &[])
        .expect("custom UI shader using @binding(10) and @binding(11) pointer must link and validate");
    let module = naga::front::wgsl::parse_str(&linked).expect("validated custom UI WGSL");
    assert_eq!(module.entry_points.len(), 1);
    assert_eq!(module.entry_points[0].name, "main");
    let mut group1_bindings: Vec<u32> = module
        .global_variables
        .iter()
        .filter_map(|(_, var)| {
            var.binding
                .as_ref()
                .filter(|b| b.group == 1)
                .map(|b| b.binding)
        })
        .collect();
    group1_bindings.sort_unstable();
    assert!(
        group1_bindings.contains(&crate::render::ui_quad::UI_QUAD_CUSTOM_UNIFORM_BINDING),
        "custom_uniform binding 10 must be present"
    );
    assert!(
        group1_bindings.contains(&crate::render::ui_quad::UI_QUAD_POINTER_BINDING),
        "pointer binding 11 must be present"
    );
}

#[test]
fn hiraku_ui_module_eliminates_manual_bindings_for_custom_ui_shaders() {
    use bevy::prelude::*;

    // Load `hiraku::ui` through the real production `PostProcessPlugin` registration
    // (no manual injection into `ShaderCache`) to verify runtime module availability.
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default()))
        .init_asset::<Shader>()
        .init_asset_loader::<bevy::shader::ShaderLoader>()
        .init_asset::<Image>()
        .add_plugins(crate::effect::post_process::PostProcessPlugin);
    app.update();

    assert!(
        app.world()
            .resource::<Assets<Shader>>()
            .iter()
            .any(|(_, shader)| shader.path == "embedded://hiraku/ui.wesl"),
        "hiraku::ui module must be registered in Assets<Shader> on startup"
    );

    let mut cache = ShaderCache::new((), |_, source, _| match source {
        ShaderCacheSource::Wgsl(source) => {
            let module = naga::front::wgsl::parse_str(&source)
                .unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .unwrap_or_else(|error| panic!("{}", error.emit_to_string(&source)));
            Ok(source)
        }
        _ => panic!("expected linked WGSL"),
    });
    for (id, shader) in app.world().resource::<Assets<Shader>>().iter() {
        cache.set_shader(id, shader.clone());
    }
    let id = |n| AssetId::Uuid {
        uuid: uuid::Uuid::from_u128(n),
    };
    cache.set_shader(
        id(1),
        Shader::from_wesl(
            "struct UiVertexOutput { @builtin(position) position: vec4<f32>, @location(0) uv: vec2<f32>, @location(1) color: vec4<f32>, };",
            "embedded://bevy_ui_render/ui_vertex_output.wesl",
        ),
    );
    cache.set_shader(
        id(2),
        Shader::from_wesl(
            include_str!("../../../hiraku_sprite3d/src/sampling.wesl"),
            "embedded://hiraku_sprite3d/sampling.wesl",
        ),
    );

    // 1. Pure `hiraku::ui` import shader with ZERO `@group(...) @binding(...)` declarations!
    let zero_binding_source = r#"
        import hiraku::ui::{
            VertexOutput,
            Pointer,
            pointer,
            clock,
            tint,
            parameters,
            texture1,
            source_sampler,
            localUv,
            sampleSource,
        };

        fn pointer_glow(uv: vec2<f32>, p: Pointer) -> f32 {
            let dist = length(uv - p.uv);
            return smoothstep(0.25, 0.0, dist) * p.inside * mix(1.0, 1.5, p.pressed);
        }

        @fragment
        fn main(in: VertexOutput) -> @location(0) vec4<f32> {
            let uv = localUv(in);
            let base = sampleSource(uv) * tint;
            let aux = textureSample(texture1, source_sampler, uv);
            let glow = pointer_glow(uv, pointer) * (0.5 + 0.5 * sin(clock.x + parameters.x));
            return vec4<f32>(mix(base.rgb, aux.rgb, 0.1) + vec3<f32>(glow), base.a);
        }
    "#;
    assert!(
        !zero_binding_source.contains("@group(") && !zero_binding_source.contains("@binding("),
        "author shader must contain zero manual @group/@binding annotations"
    );
    let zero_binding_id = id(10);
    cache.set_shader(
        zero_binding_id,
        Shader::from_wesl(
            zero_binding_source,
            "embedded://fixture/custom_ui_hiraku_import.wesl",
        ),
    );
    let linked = cache
        .get(0, zero_binding_id, &[])
        .expect("custom UI shader importing hiraku::ui with zero manual bindings must link and validate");
    let module = naga::front::wgsl::parse_str(&linked).expect("validated hiraku::ui WGSL");
    assert_eq!(module.entry_points.len(), 1);
    assert_eq!(module.entry_points[0].name, "main");
    let mut group1_bindings: Vec<u32> = module
        .global_variables
        .iter()
        .filter_map(|(_, var)| {
            var.binding
                .as_ref()
                .filter(|b| b.group == 1)
                .map(|b| b.binding)
        })
        .collect();
    group1_bindings.sort_unstable();
    for required in [
        0u32,
        1,
        2,
        3,
        4,
        5,
        6,
        7,
        crate::render::ui_quad::UI_QUAD_POINTER_BINDING,
        14,
        15,
    ] {
        assert!(
            group1_bindings.contains(&required),
            "expected linked hiraku::ui shader to emit @group(1) @binding({required}), got {group1_bindings:?}"
        );
    }

    // 2. Coexistence: `hiraku::ui` import + user-defined `.shaderParam(...)` at `@group(1) @binding(10)`.
    let with_custom_param = r#"
        import hiraku::ui::{UiVertexOutput, pointer, tint, sampleSource};

        struct CustomHoverUniform {
            radius: f32,
            strength: f32,
        }
        @group(1) @binding(10) var<uniform> params: CustomHoverUniform;

        @fragment
        fn main(in: UiVertexOutput) -> @location(0) vec4<f32> {
            let base = sampleSource(in.uv) * tint;
            let glow = smoothstep(max(params.radius, 0.001), 0.0, length(in.uv - pointer.uv))
                * params.strength * pointer.inside;
            return vec4<f32>(base.rgb + vec3<f32>(glow), base.a);
        }
    "#;
    let with_param_id = id(11);
    cache.set_shader(
        with_param_id,
        Shader::from_wesl(
            with_custom_param,
            "embedded://fixture/custom_ui_hiraku_import_with_param.wesl",
        ),
    );
    let linked_param = cache
        .get(1, with_param_id, &[])
        .expect("hiraku::ui + @binding(10) custom_uniform shader must link and validate");
    let module_param =
        naga::front::wgsl::parse_str(&linked_param).expect("validated hiraku::ui + param WGSL");
    let param_bindings: Vec<u32> = module_param
        .global_variables
        .iter()
        .filter_map(|(_, var)| {
            var.binding
                .as_ref()
                .filter(|b| b.group == 1)
                .map(|b| b.binding)
        })
        .collect();
    assert!(param_bindings.contains(&crate::render::ui_quad::UI_QUAD_CUSTOM_UNIFORM_BINDING));
    assert!(param_bindings.contains(&crate::render::ui_quad::UI_QUAD_POINTER_BINDING));
}
