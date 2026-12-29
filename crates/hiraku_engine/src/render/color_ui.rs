//! Keep Bevy's native UI geometry, clipping, nine-slicing and batching. Only
//! specialize the fragment shader of completed image/UI/video batches when necessary,
//! and configure `WorldCamera` / `CompositeCamera` view targets when `BlendSpace::Srgb` is active.
use bevy::{
    camera::CompositingSpace,
    core_pipeline::core_3d::Transparent3d,
    prelude::*,
    render::{
        Extract, ExtractSchedule, Render, RenderApp, RenderSystems,
        camera::{CameraMainPassTextureFormats, extract_cameras},
        render_phase::{PhaseItem, ViewSortedRenderPhases},
        render_resource::*,
        sync_world::RenderEntity,
        view::{ExtractedView, ResolveCompositingSpaces, ResolvedCompositingSpace},
    },
    shader::ShaderDefVal,
    ui_render::{
        RenderUiSystems, UiBatch, UiViewTarget, prepare_uinodes, render_pass::TransparentUi,
    },
};
use hiraku_sprite3d::sampling::ImageSampling;

/// Render-world marker placed on `WorldCamera` and `CompositeCamera` views when the active
/// project selects `BlendSpace::Srgb`, switching their `ViewTarget` to `Rgba8Unorm` with
/// `ResolvedCompositingSpace(Some(CompositingSpace::Srgb))` while keeping `HirakuCanvas.image`
/// in `Rgba8UnormSrgb` for downstream window/IPC/screenshot consumers.
#[derive(Component, Clone, Copy, Debug)]
pub(crate) struct SrgbBlendView;

pub(crate) fn install(app: &mut App) {
    bevy::asset::embedded_asset!(app, "shaders/color_ui.wesl");
    bevy::asset::embedded_asset!(app, "shaders/color_ui_slice.wesl");
    bevy::asset::embedded_asset!(app, "shaders/yuv420_srgb.wesl");
    if let Some(render) = app.get_sub_app_mut(RenderApp) {
        render
            .add_systems(
                ExtractSchedule,
                configure_extracted_blend_space_views
                    .after(extract_cameras)
                    .before(RenderUiSystems::ExtractCameraViews),
            )
            .add_systems(
                Render,
                apply_srgb_view_target_format
                    .after(RenderSystems::ExtractCommands)
                    .before(RenderSystems::PrepareAssets),
            )
            .add_systems(
                Render,
                apply_srgb_compositing_space
                    .in_set(RenderSystems::CreateViews)
                    .after(ResolveCompositingSpaces),
            )
            .add_systems(
                Render,
                (specialize_batches, specialize_world_video_srgb)
                    .after(prepare_uinodes)
                    .after(bevy::ui_render::ui_texture_slice_pipeline::prepare_ui_slices)
                    .in_set(RenderSystems::PrepareBindGroups),
            );
    }
}

fn configure_extracted_blend_space_views(
    mut commands: Commands,
    blend_space: Extract<Option<Res<crate::BlendSpace>>>,
    canvas_cameras: Extract<
        Query<
            (&RenderEntity, Has<bevy::camera::Hdr>),
            Or<(
                With<crate::render::camera::WorldCamera>,
                With<crate::display::CompositeCamera>,
            )>,
        >,
    >,
    mut main_pass_formats: ResMut<CameraMainPassTextureFormats>,
) {
    let srgb_blend = blend_space
        .as_ref()
        .as_ref()
        .is_some_and(|space| space.is_srgb());
    for (render_entity, hdr) in &canvas_cameras {
        let entity = render_entity.id();
        if srgb_blend && !hdr {
            main_pass_formats.0.insert(entity, TextureFormat::Rgba8Unorm);
            commands.entity(entity).try_insert(SrgbBlendView);
        } else {
            commands.entity(entity).try_remove::<SrgbBlendView>();
        }
    }
}

fn apply_srgb_view_target_format(mut views: Query<&mut ExtractedView, With<SrgbBlendView>>) {
    for mut view in &mut views {
        view.target_format = TextureFormat::Rgba8Unorm;
    }
}

fn apply_srgb_compositing_space(
    mut views: Query<&mut ResolvedCompositingSpace, With<SrgbBlendView>>,
) {
    for mut resolved in &mut views {
        *resolved = ResolvedCompositingSpace(Some(CompositingSpace::Srgb));
    }
}

fn is_yuv420_shader(server: &AssetServer, shader: &Handle<Shader>) -> bool {
    server
        .get_path(shader.id())
        .is_some_and(|path| path.source().as_str() == Some("embedded") && path.path() == std::path::Path::new("hiraku_video/shaders/yuv420.wesl"))
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum UiPipelineVariantKey {
    Ui {
        base: CachedRenderPipelineId,
        mode: u32,
        srgb_blend: bool,
    },
    VideoSrgb {
        base: CachedRenderPipelineId,
    },
}

#[allow(clippy::too_many_arguments)]
fn specialize_batches(
    sampling: Res<ImageSampling>,
    server: Res<AssetServer>,
    cache: Res<PipelineCache>,
    batches: Query<&UiBatch>,
    sliced: Query<&bevy::ui_render::ui_texture_slice_pipeline::UiTextureSlicerBatch>,
    ui_views: Query<(&ExtractedView, &UiViewTarget)>,
    srgb_views: Query<(), With<SrgbBlendView>>,
    mut phases: ResMut<ViewSortedRenderPhases<TransparentUi>>,
    mut variants: Local<std::collections::HashMap<UiPipelineVariantKey, CachedRenderPipelineId>>,
    mut base_of_variant: Local<
        std::collections::HashMap<CachedRenderPipelineId, CachedRenderPipelineId>,
    >,
) {
    for (retained_view, phase) in phases.iter_mut() {
        let view_srgb_blend = ui_views.iter().any(|(view, target)| {
            view.retained_view_entity == *retained_view && srgb_views.contains(target.0)
        });
        for (_, item) in &mut phase.items {
            let original = base_of_variant
                .get(&item.pipeline)
                .copied()
                .unwrap_or(item.pipeline);
            if original == CachedRenderPipelineId::INVALID {
                continue;
            }
            let (image, slices) = if let Ok(batch) = batches.get(item.entity()) {
                (batch.image, false)
            } else if let Ok(batch) = sliced.get(item.entity()) {
                (batch.image, true)
            } else {
                if view_srgb_blend
                    && cache
                        .get_render_pipeline_descriptor(original)
                        .fragment
                        .as_ref()
                        .is_some_and(|f| is_yuv420_shader(&server, &f.shader))
                {
                    let key = UiPipelineVariantKey::VideoSrgb { base: original };
                    let pipeline = *variants.entry(key).or_insert_with(|| {
                        let mut descriptor = cache.get_render_pipeline_descriptor(original).clone();
                        if let Some(fragment) = &mut descriptor.fragment {
                            fragment.shader = bevy::asset::load_embedded_asset!(
                                &*server,
                                "shaders/yuv420_srgb.wesl"
                            );
                        }
                        cache.queue_render_pipeline(descriptor)
                    });
                    base_of_variant.insert(pipeline, original);
                    item.pipeline = pipeline;
                } else {
                    item.pipeline = original;
                }
                continue;
            };

            if !view_srgb_blend {
                if sampling.is_srgb_blend() {
                    // Host/editor UI camera remains in linear space even while the embedded
                    // game canvas runs in `BlendSpace::Srgb`.
                    item.pipeline = original;
                    continue;
                }
                let mode = sampling.0.get(&image).copied().unwrap_or(0);
                if mode == 0 {
                    item.pipeline = original;
                    continue;
                }
                let key = UiPipelineVariantKey::Ui {
                    base: original,
                    mode,
                    srgb_blend: false,
                };
                let pipeline = *variants.entry(key).or_insert_with(|| {
                    let mut descriptor = cache.get_render_pipeline_descriptor(original).clone();
                    if let Some(fragment) = &mut descriptor.fragment {
                        fragment.shader = if slices {
                            bevy::asset::load_embedded_asset!(
                                &*server,
                                "shaders/color_ui_slice.wesl"
                            )
                        } else {
                            bevy::asset::load_embedded_asset!(&*server, "shaders/color_ui.wesl")
                        };
                        fragment
                            .shader_defs
                            .push(ShaderDefVal::UInt("COLOR_SAMPLING".into(), mode));
                        fragment
                            .shader_defs
                            .push(ShaderDefVal::Bool("SRGB_BLEND_SPACE".into(), false));
                    }
                    cache.queue_render_pipeline(descriptor)
                });
                base_of_variant.insert(pipeline, original);
                item.pipeline = pipeline;
                continue;
            }

            let mode = if image == AssetId::default() {
                0
            } else {
                sampling.0.get(&image).copied().unwrap_or(5)
            };
            let key = UiPipelineVariantKey::Ui {
                base: original,
                mode,
                srgb_blend: true,
            };
            let pipeline = *variants.entry(key).or_insert_with(|| {
                let mut descriptor = cache.get_render_pipeline_descriptor(original).clone();
                if let Some(fragment) = &mut descriptor.fragment {
                    fragment.shader = if slices {
                        bevy::asset::load_embedded_asset!(&*server, "shaders/color_ui_slice.wesl")
                    } else {
                        bevy::asset::load_embedded_asset!(&*server, "shaders/color_ui.wesl")
                    };
                    fragment
                        .shader_defs
                        .push(ShaderDefVal::UInt("COLOR_SAMPLING".into(), mode));
                    fragment
                        .shader_defs
                        .push(ShaderDefVal::Bool("SRGB_BLEND_SPACE".into(), true));
                }
                cache.queue_render_pipeline(descriptor)
            });
            base_of_variant.insert(pipeline, original);
            item.pipeline = pipeline;
        }
    }
}

fn specialize_world_video_srgb(
    server: Res<AssetServer>,
    cache: Res<PipelineCache>,
    srgb_views: Query<&ExtractedView, With<SrgbBlendView>>,
    phases: Option<ResMut<ViewSortedRenderPhases<Transparent3d>>>,
    mut variants: Local<
        std::collections::HashMap<CachedRenderPipelineId, CachedRenderPipelineId>,
    >,
    mut base_of_variant: Local<
        std::collections::HashMap<CachedRenderPipelineId, CachedRenderPipelineId>,
    >,
) {
    let Some(mut phases) = phases else {
        return;
    };
    if srgb_views.is_empty() && base_of_variant.is_empty() {
        return;
    }
    for (retained_view, phase) in phases.iter_mut() {
        let view_srgb_blend = srgb_views
            .iter()
            .any(|view| view.retained_view_entity == *retained_view);
        for (_, item) in &mut phase.items {
            let original = base_of_variant
                .get(&item.pipeline)
                .copied()
                .unwrap_or(item.pipeline);
            if original == CachedRenderPipelineId::INVALID {
                continue;
            }
            if view_srgb_blend
                && cache
                    .get_render_pipeline_descriptor(original)
                    .fragment
                    .as_ref()
                    .is_some_and(|f| is_yuv420_shader(&server, &f.shader))
            {
                let pipeline = *variants.entry(original).or_insert_with(|| {
                    let mut descriptor = cache.get_render_pipeline_descriptor(original).clone();
                    if let Some(fragment) = &mut descriptor.fragment {
                        fragment.shader = bevy::asset::load_embedded_asset!(
                            &*server,
                            "shaders/yuv420_srgb.wesl"
                        );
                    }
                    cache.queue_render_pipeline(descriptor)
                });
                base_of_variant.insert(pipeline, original);
                item.pipeline = pipeline;
            } else if item.pipeline != original {
                item.pipeline = original;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn srgb_to_linear_channel(s: f32) -> f32 {
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }

    fn linear_to_srgb_channel(l: f32) -> f32 {
        let c = l.max(0.0);
        if c <= 0.0031308 {
            c * 12.92
        } else {
            1.055 * c.powf(1.0 / 2.4) - 0.055
        }
    }

    /// Simulates the complete GPU sampling -> fragment decode -> premultiplied hardware blend ->
    /// `UpscalingPlugin` blit -> `HirakuCanvas` (`Rgba8UnormSrgb` view) -> swapchain (`Bgra8UnormSrgb`)
    /// pipeline for an sRGB PNG texel `[rgb_u8; 3]` with `alpha` composited over `[dst_u8; 3]`.
    fn simulate_canvas_and_swapchain_u8(
        src_rgb_u8: u8,
        alpha: f32,
        dst_rgb_u8: u8,
        space: crate::BlendSpace,
    ) -> (u8, u8) {
        let src_srgb = f32::from(src_rgb_u8) / 255.0;
        let dst_srgb = f32::from(dst_rgb_u8) / 255.0;
        // 1. Source PNG is uploaded as `Rgba8UnormSrgb`, so hardware textureSample decodes sRGB -> linear.
        let sampled_linear = srgb_to_linear_channel(src_srgb);

        let canvas_byte = match space {
            crate::BlendSpace::Linear => {
                // Mode 0: fragment shader keeps linear RGB, premultiplies by alpha, and writes to
                // `ViewTarget` (`Rgba8UnormSrgb`), where hardware encodes linear -> sRGB.
                let dst_linear = srgb_to_linear_channel(dst_srgb);
                let out_linear = sampled_linear * alpha + dst_linear * (1.0 - alpha);
                let main_tex_u8 = (linear_to_srgb_channel(out_linear).clamp(0.0, 1.0) * 255.0)
                    .round() as u8;
                // UpscalingPlugin blits `Rgba8UnormSrgb` -> `HirakuCanvas` (`Rgba8UnormSrgb` view)
                // with `source_space: None`: hardware decodes sRGB->linear and re-encodes linear->sRGB.
                let blit_sample = srgb_to_linear_channel(f32::from(main_tex_u8) / 255.0);
                (linear_to_srgb_channel(blit_sample).clamp(0.0, 1.0) * 255.0).round() as u8
            }
            crate::BlendSpace::Srgb => {
                // Mode 5: fragment shader decodes `linear_to_srgb_rgb(sampled_linear)` -> raw sRGB,
                // premultiplies by alpha, and writes to `ViewTarget` (`Rgba8Unorm`), where hardware
                // blends directly in sRGB space without transfer conversion.
                let frag_srgb = linear_to_srgb_channel(sampled_linear);
                let out_srgb = frag_srgb * alpha + dst_srgb * (1.0 - alpha);
                let main_tex_u8 = (out_srgb.clamp(0.0, 1.0) * 255.0).round() as u8;
                // UpscalingPlugin blits `Rgba8Unorm` (`ResolvedCompositingSpace::Srgb`) ->
                // `HirakuCanvas` (`Rgba8UnormSrgb` view) with `SRGB_TO_LINEAR`: shader converts
                // sRGB->linear, and `Rgba8UnormSrgb` attachment hardware re-encodes linear->sRGB!
                let blit_linear = srgb_to_linear_channel(f32::from(main_tex_u8) / 255.0);
                (linear_to_srgb_channel(blit_linear).clamp(0.0, 1.0) * 255.0).round() as u8
            }
        };

        // 2. PresentationCamera / Editor ImageNode samples `HirakuCanvas` (`Rgba8UnormSrgb` view)
        // in linear space and renders onto an sRGB window swapchain (`Bgra8UnormSrgb`).
        let presentation_linear = srgb_to_linear_channel(f32::from(canvas_byte) / 255.0);
        let swapchain_byte =
            (linear_to_srgb_channel(presentation_linear).clamp(0.0, 1.0) * 255.0).round() as u8;
        (canvas_byte, swapchain_byte)
    }

    #[test]
    fn end_to_end_blend_space_pixel_math_matches_srgb_64_vs_linear_94_and_preserves_opaque_128() {
        // Opaque `[128, 128, 128]` (`alpha = 1.0`) MUST remain `[128, 128, 128]` on both
        // `HirakuCanvas` (screenshot / IPC bytes) and the sRGB swapchain in BOTH modes!
        assert_eq!(
            simulate_canvas_and_swapchain_u8(128, 1.0, 0, crate::BlendSpace::Linear),
            (128, 128)
        );
        assert_eq!(
            simulate_canvas_and_swapchain_u8(128, 1.0, 0, crate::BlendSpace::Srgb),
            (128, 128)
        );

        // Semi-transparent `[128, 128, 128]` with `alpha = 0.5` over `[0, 0, 0]`:
        // - Exact IEC 61966-2-1 linear blend space:
        //   `linear_to_srgb(srgb_to_linear(128/255) * 0.5) * 255 = 91.85 -> 92` (~94 under pure gamma 2.2)
        // - sRGB blend space: `128 * 0.5 = 64`
        let (lin_canvas, lin_swap) =
            simulate_canvas_and_swapchain_u8(128, 0.5, 0, crate::BlendSpace::Linear);
        assert_eq!((lin_canvas, lin_swap), (92, 92));

        let (srgb_canvas, srgb_swap) =
            simulate_canvas_and_swapchain_u8(128, 0.5, 0, crate::BlendSpace::Srgb);
        assert_eq!((srgb_canvas, srgb_swap), (64, 64));

        // Verify vertex/uniform tint helper `linear_vec4_to_srgb` recovers exact sRGB `[128, 128, 128]`
        // from Bevy's linearized `Color::srgba_u8(128, 128, 128, 128)`.
        let linear_tint = Color::srgba_u8(128, 128, 128, 128).to_linear().to_vec4();
        let recovered = crate::render::character_part::linear_vec4_to_srgb(linear_tint);
        assert!((recovered.x * 255.0 - 128.0).abs() < 1e-3);
        assert!((recovered.w * 255.0 - 128.0).abs() < 1e-3);
    }

    #[test]
    fn apply_srgb_compositing_space_marks_only_srgb_blend_views() {
        use bevy::{
            ecs::system::RunSystemOnce,
            render::sync_world::MainEntity,
            render::view::RetainedViewEntity,
        };

        let make_view = |id: u32| ExtractedView {
            retained_view_entity: RetainedViewEntity::new(
                MainEntity::from(Entity::from_raw_u32(id).unwrap()),
                None,
                0,
            ),
            clip_from_view: Mat4::IDENTITY,
            world_from_view: GlobalTransform::IDENTITY,
            clip_from_world: None,
            target_format: TextureFormat::Rgba8UnormSrgb,
            viewport: UVec4::new(0, 0, 64, 32),
            color_grading: Default::default(),
            invert_culling: false,
        };

        let mut world = World::new();
        let canvas_view = world
            .spawn((
                make_view(1),
                ResolvedCompositingSpace(None),
                SrgbBlendView,
            ))
            .id();
        let host_view = world.spawn((make_view(2), ResolvedCompositingSpace(None))).id();

        world
            .run_system_once(apply_srgb_view_target_format)
            .expect("run apply_srgb_view_target_format");
        world
            .run_system_once(apply_srgb_compositing_space)
            .expect("run apply_srgb_compositing_space");

        assert_eq!(
            world.get::<ExtractedView>(canvas_view).unwrap().target_format,
            TextureFormat::Rgba8Unorm
        );
        assert_eq!(
            world.get::<ResolvedCompositingSpace>(canvas_view).copied(),
            Some(ResolvedCompositingSpace(Some(CompositingSpace::Srgb)))
        );
        assert_eq!(
            world.get::<ExtractedView>(host_view).unwrap().target_format,
            TextureFormat::Rgba8UnormSrgb
        );
        assert_eq!(
            world.get::<ResolvedCompositingSpace>(host_view).copied(),
            Some(ResolvedCompositingSpace(None))
        );
    }

    #[test]
    #[ignore = "requires a real graphics adapter; offscreen, no audio or window"]
    fn gpu_offscreen_hiraku_canvas_readback_verifies_linear_94_vs_srgb_64_and_opaque_128() {
        use crate::{
            BlendSpace, HirakuCanvas,
            effect::post_process::{PostProcessPlugin, PostProcessSettings},
            render::{
                camera::{WorldCamera, new_canvas_target_image, scene_layer},
                world_sprite::WorldSprite,
            },
        };
        use bevy::{
            app::PluginsState,
            asset::RenderAssetUsages,
            camera::{CameraMainTextureUsages, ClearColorConfig, RenderTarget, ScalingMode},
            core_pipeline::tonemapping::Tonemapping,
            render::{
                extract_resource::ExtractResourcePlugin,
                gpu_readback::{Readback, ReadbackComplete},
                render_resource::{Extent3d, TextureDimension, TextureFormat, TextureUsages},
            },
            window::ExitCondition,
        };
        use std::time::{Duration, Instant};

        const W: u32 = 64;
        const H: u32 = 32;

        #[derive(Resource, Default)]
        struct ReadbackFrame {
            seq: u64,
            bytes: Vec<u8>,
        }

        let mut app = App::new();
        app.add_plugins(
            DefaultPlugins
                .set(WindowPlugin {
                    primary_window: None,
                    exit_condition: ExitCondition::DontExit,
                    ..default()
                })
                .disable::<bevy::winit::WinitPlugin>()
                .disable::<bevy::audio::AudioPlugin>()
                .disable::<bevy::render::pipelined_rendering::PipelinedRenderingPlugin>(),
        )
        .insert_resource(BlendSpace::Linear)
        .init_asset::<crate::render::character_part::AlphaMaskMaterial>()
        .init_asset::<crate::render::character_part::MultiplyMaterial>()
        .init_asset::<crate::effect::transition::RuleTransitionMaterial>()
        .init_asset::<crate::effect::custom::CustomScreenEffectMaterial>()
        .init_asset::<crate::render::ui_quad::UiQuadMaterial>()
        .add_plugins((
            ExtractResourcePlugin::<BlendSpace>::default(),
            hiraku_sprite3d::Sprite3dPlugin,
            crate::texture::ArtworkPlugin,
            PostProcessPlugin,
        ))
        .init_resource::<ReadbackFrame>();
        crate::render::world_sprite::install(&mut app);

        while app.plugins_state() == PluginsState::Adding {
            bevy::tasks::tick_global_task_pools_on_main_thread();
        }
        app.finish();
        app.cleanup();

        let world = app.world_mut();
        let mut target = new_canvas_target_image(W, H);
        target.texture_descriptor.usage |= TextureUsages::COPY_SRC;
        let target_handle = world.resource_mut::<Assets<Image>>().add(target);
        world.insert_resource(HirakuCanvas {
            image: target_handle.clone(),
            size: UVec2::new(W, H),
        });

        let mut projection = OrthographicProjection::default_3d();
        projection.scaling_mode = ScalingMode::FixedVertical {
            viewport_height: H as f32,
        };
        let camera = world
            .spawn((
                Camera3d::default(),
                Camera {
                    clear_color: ClearColorConfig::Custom(Color::BLACK),
                    ..default()
                },
                Projection::Orthographic(projection),
                Transform::from_xyz(0.0, 0.0, 10.0),
                Msaa::Off,
                Tonemapping::None,
                bevy::core_pipeline::tonemapping::DebandDither::Disabled,
                WorldCamera,
                IsDefaultUiCamera,
                scene_layer(),
                RenderTarget::Image(target_handle.clone().into()),
                PostProcessSettings::default(),
                CameraMainTextureUsages::default().with(TextureUsages::COPY_DST),
            ))
            .id();

        let gray_opaque_tex = world.resource_mut::<Assets<Image>>().add(Image::new_fill(
            Extent3d {
                width: 8,
                height: 8,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            &[128, 128, 128, 255],
            TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::default(),
        ));
        let gray_half_tex = world.resource_mut::<Assets<Image>>().add(Image::new_fill(
            Extent3d {
                width: 8,
                height: 8,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            &[128, 128, 128, 128],
            TextureFormat::Rgba8UnormSrgb,
            RenderAssetUsages::default(),
        ));

        // Left quadrant (x in 0..16): opaque `[128, 128, 128, 255]` WorldSprite
        let mut left_sprite = WorldSprite::from_image(gray_opaque_tex.clone());
        left_sprite.custom_size = Some(Vec2::new(16.0, H as f32));
        world.spawn((
            left_sprite,
            Transform::from_xyz(-24.0, 0.0, 0.0),
            Visibility::default(),
            scene_layer(),
        ));

        // Mid-left quadrant (x in 16..32): 50% alpha `[128, 128, 128, 128]` WorldSprite over black
        let mut mid_sprite = WorldSprite::from_image(gray_half_tex.clone());
        mid_sprite.custom_size = Some(Vec2::new(16.0, H as f32));
        world.spawn((
            mid_sprite,
            Transform::from_xyz(-8.0, 0.0, 0.0),
            Visibility::default(),
            scene_layer(),
        ));

        // Mid-right quadrant (x in 32..48): opaque UI BackgroundColor(srgba_u8(128, 128, 128, 255))
        world.spawn((
            Node {
                left: px(32),
                top: px(0),
                width: px(16),
                height: px(H),
                position_type: PositionType::Absolute,
                ..default()
            },
            UiTargetCamera(camera),
            BackgroundColor(Color::srgba_u8(128, 128, 128, 255)),
        ));

        // Right quadrant (x in 48..64): 50% alpha UI ImageNode `[128, 128, 128, 128]` over black
        world.spawn((
            Node {
                left: px(48),
                top: px(0),
                width: px(16),
                height: px(H),
                position_type: PositionType::Absolute,
                ..default()
            },
            UiTargetCamera(camera),
            ImageNode::new(gray_half_tex),
        ));

        world
            .spawn(Readback::texture(target_handle))
            .observe(|e: On<ReadbackComplete>, mut frame: ResMut<ReadbackFrame>| {
                frame.seq += 1;
                frame.bytes.clone_from(&e.data);
            });

        let wait_for_expected = |app: &mut App, label: &str, expected_half: u8| {
            let start_seq = app.world().resource::<ReadbackFrame>().seq;
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                app.update();
                let rf = app.world().resource::<ReadbackFrame>();
                if rf.seq > start_seq + 2 && rf.bytes.len() == (W * H * 4) as usize {
                    let sample = |x: u32, y: u32| -> [u8; 4] {
                        let idx = ((y * W + x) * 4) as usize;
                        rf.bytes[idx..idx + 4].try_into().unwrap()
                    };
                    let s_opaque = sample(8, H / 2);
                    let s_half = sample(24, H / 2);
                    let ui_opaque = sample(40, H / 2);
                    let ui_half = sample(56, H / 2);

                    let ok = s_opaque[0].abs_diff(128) <= 1
                        && s_opaque[3] == 255
                        && ui_opaque[0].abs_diff(128) <= 1
                        && ui_opaque[3] == 255
                        && s_half[0].abs_diff(expected_half) <= 2
                        && ui_half[0].abs_diff(expected_half) <= 2;
                    if ok {
                        eprintln!(
                            "{label}: sprite_opaque={s_opaque:?}, sprite_half={s_half:?}, ui_opaque={ui_opaque:?}, ui_half={ui_half:?}"
                        );
                        return;
                    }
                    assert!(
                        Instant::now() < deadline,
                        "{label} pixel mismatch: expected half≈{expected_half}, got sprite_opaque={s_opaque:?}, sprite_half={s_half:?}, ui_opaque={ui_opaque:?}, ui_half={ui_half:?}"
                    );
                } else {
                    assert!(Instant::now() < deadline, "{label} timed out waiting for GPU readback");
                }
                std::thread::sleep(Duration::from_millis(4));
            }
        };

        // 1. Default BlendSpace::Linear -> opaque = 128, 50% alpha over black ≈ 92 (IEC sRGB)
        wait_for_expected(&mut app, "BlendSpace::Linear", 92);

        // 2. Hot-switch to BlendSpace::Srgb -> opaque STILL = 128, 50% alpha over black ≈ 64!
        *app.world_mut().resource_mut::<BlendSpace>() = BlendSpace::Srgb;
        wait_for_expected(&mut app, "BlendSpace::Srgb", 64);

        // 3. Hot-switch back to BlendSpace::Linear -> opaque = 128, 50% alpha over black ≈ 92!
        *app.world_mut().resource_mut::<BlendSpace>() = BlendSpace::Linear;
        wait_for_expected(&mut app, "BlendSpace::Linear (restored)", 92);
    }
}
