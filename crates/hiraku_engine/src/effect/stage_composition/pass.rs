use super::{CompositionGpu, CompositionGpuStatus as Status, FrozenStage, Reveal, WorldCamera};
use crate::effect::{
    background::BackgroundComposite, kawase::BlurPipeline,
    post_process::{EffectPipeline, PostProcessSettings}, program::LayerEffectShaders,
};
use bevy::{
    asset::LoadState,
    core_pipeline::FullscreenShader,
    pbr::{PreparedMaterial, RenderMaterialInstances, SpecializedMaterialPipelineCache},
    prelude::*,
    render::{
        erased_render_asset::ErasedRenderAssets,
        render_asset::RenderAssets,
        render_resource::{binding_types::{sampler, texture_2d, uniform_buffer}, *},
        renderer::{RenderContext, RenderDevice, RenderQueue, ViewQuery},
        texture::GpuImage,
        view::{ExtractedView, ViewTarget, visibility::RenderVisibleEntities},
    },
    shader::ShaderCacheError,
};
use std::collections::HashMap;

#[derive(Resource, Default)]
pub(super) struct StagePass {
    frozen: Option<Frozen>,
    pipeline: Option<BlendPipeline>,
    // Only published in Cleanup, after the render graph submitted the frame.
    outcome: Option<Status>,
}

struct Frozen {
    generation: u64,
    stage: FrozenStage,
    view: TextureView,
    // The camera's ping-pong targets are reused by UI and the next frame.
    // Retain the actual pre-UI blend while a reveal can be superseded.
    presented: Option<FrozenStage>,
    uniform: UniformBuffer<Vec4>,
    // The main target ping-pongs between two views during post-processing.
    groups: [Option<(TextureViewId, TextureViewId, BindGroup)>; 2],
    next_group: usize,
}

impl Frozen {
    fn capture(generation: u64, target: &ViewTarget, ctx: &mut RenderContext) -> Result<Self, &'static str> {
        let stage = FrozenStage::capture(target, ctx)?;
        Ok(Self {
            generation,
            view: stage.view(),
            stage,
            presented: None,
            uniform: UniformBuffer::default(),
            groups: [None, None],
            next_group: 0,
        })
    }
}

struct BlendPipeline {
    layout: BindGroupLayoutDescriptor,
    shader: Handle<Shader>,
    sampler: Sampler,
    formats: HashMap<TextureFormat, CachedRenderPipelineId>,
}

impl BlendPipeline {
    fn new(server: &AssetServer, device: &RenderDevice) -> Self {
        let sample = TextureSampleType::Float { filterable: false };
        let layout = BindGroupLayoutDescriptor::new("hiraku_stage_reveal", &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (texture_2d(sample), texture_2d(sample), texture_2d(TextureSampleType::Float { filterable: true }),
                uniform_buffer::<Vec4>(false), sampler(SamplerBindingType::Filtering)),
        ));
        Self {
            layout,
            shader: server.load("embedded://hiraku_engine/effect/shaders/stage_composition.wesl"),
            sampler: device.create_sampler(&SamplerDescriptor {
                mag_filter: FilterMode::Linear, min_filter: FilterMode::Linear, ..default()
            }),
            formats: HashMap::new(),
        }
    }

    fn specialize(&mut self, format: TextureFormat, fullscreen: &FullscreenShader, cache: &PipelineCache) -> CachedRenderPipelineId {
        *self.formats.entry(format).or_insert_with(|| cache.queue_render_pipeline(RenderPipelineDescriptor {
            label: Some("hiraku_stage_reveal".into()),
            layout: vec![self.layout.clone()],
            vertex: fullscreen.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: self.shader.clone(),
                targets: vec![Some(ColorTargetState { format, blend: None, write_mask: ColorWrites::ALL })],
                ..default()
            }),
            ..default()
        }))
    }
}

pub(super) fn initialize(mut commands: Commands) {
    // RenderStartup runs again on device loss. Never reconstruct an already
    // acknowledged freeze by accidentally capturing the replacement scene.
    commands.insert_resource(StagePass::default());
}

fn pipeline_ready(cache: &PipelineCache, id: CachedRenderPipelineId, server: &AssetServer) -> Result<bool, &'static str> {
    match cache.get_render_pipeline_state(id) {
        CachedPipelineState::Ok(_) => Ok(true),
        CachedPipelineState::Err(ShaderCacheError::ShaderNotLoaded(id)) => {
            if matches!(server.load_state(*id), LoadState::Failed(_)) {
                Err("stage shader asset failed to load")
            } else { Ok(false) }
        }
        CachedPipelineState::Err(ShaderCacheError::ShaderImportNotYetAvailable)
        | CachedPipelineState::Queued | CachedPipelineState::Creating(_) => Ok(false),
        CachedPipelineState::Err(_) => Err("stage render pipeline failed to compile"),
    }
}

// CPU entrances may finish before a newly visible mesh, material, shader or
// layer effect can participate in the destination frame.
#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct StageDraws<'w> {
    specialized: Res<'w, SpecializedMaterialPipelineCache>,
    instances: Res<'w, RenderMaterialInstances>,
    materials: Res<'w, ErasedRenderAssets<PreparedMaterial>>,
    effects: Res<'w, EffectPipeline>,
    blur: Res<'w, BlurPipeline>,
}

impl StageDraws<'_> {
    fn effects_ready(
        &self, target: &ViewTarget, settings: &PostProcessSettings,
        programs: Option<&LayerEffectShaders>, background: Option<&BackgroundComposite>,
        cache: &PipelineCache, server: &AssetServer,
    ) -> Result<bool, &'static str> {
        for (stage, layer) in [(0, &settings.scene), (3, &settings.background)] {
            let custom = programs.and_then(|p| p.get(stage)).is_some();
            if !custom && !layer.is_enabled() { continue; }
            if stage == 3 {
                let Some(background) = background else { return Ok(false) };
                if !pipeline_ready(cache, background.0, server)? { return Ok(false); }
            }
            let Some(id) = self.effects.pipeline_id(target, stage, programs) else {
                return Err("stage effect has no pipeline for this target");
            };
            if !pipeline_ready(cache, id, server)? { return Ok(false); }
            if !custom && layer.blur_radius > 0.001 {
                for id in self.blur.passes {
                    if !pipeline_ready(cache, id, server)? { return Ok(false); }
                }
            }
        }
        Ok(true)
    }

    fn ready(&self, view: &ExtractedView, visible: &RenderVisibleEntities, cache: &PipelineCache, server: &AssetServer) -> Result<bool, &'static str> {
        let specialized = self.specialized.get(&view.retained_view_entity);
        if let Some(meshes) = visible.get::<Mesh3d>() {
            for (_, entity) in meshes.iter_visible() {
                // Only material meshes belong to Bevy's specialized material
                // cache. Other renderers may share the visibility class.
                let Some(instance) = self.instances.instances.get(entity) else { continue };
                if self.materials.get(instance.asset_id).is_none() { return Ok(false); }
                let Some(id) = specialized.and_then(|s| s.get(entity)) else { return Ok(false) };
                if !pipeline_ready(cache, *id, server)? { return Ok(false); }
            }
        }
        Ok(true)
    }
}

fn mask_mode(image: &GpuImage) -> Result<f32, &'static str> {
    let desc = &image.texture_descriptor;
    let view = image.texture_view_descriptor.as_ref();
    let format = view.and_then(|v| v.format).unwrap_or(desc.format);
    if desc.dimension != TextureDimension::D2 || desc.size.depth_or_array_layers != 1
        || desc.sample_count != 1 || view.and_then(|v| v.dimension).is_some_and(|v| v != TextureViewDimension::D2)
        || !desc.usage.contains(TextureUsages::TEXTURE_BINDING)
        || !matches!(format.sample_type(None, None), Some(TextureSampleType::Float { filterable: true }))
    {
        return Err("stage dissolve mask must be a filterable 2D image");
    }
    Ok(if format.components() <= 2 { 1.0 } else if format.is_srgb() { 3.0 } else { 2.0 })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn compose(
    view: ViewQuery<(
        &ViewTarget, &ExtractedView, &RenderVisibleEntities, &PostProcessSettings,
        Option<&LayerEffectShaders>, Option<&BackgroundComposite>,
    ), With<WorldCamera>>,
    gpu: Res<CompositionGpu>,
    mut state: ResMut<StagePass>,
    cache: Res<PipelineCache>,
    server: Res<AssetServer>,
    fullscreen: Res<FullscreenShader>,
    images: Res<RenderAssets<GpuImage>>,
    draws: StageDraws,
    queue: Res<RenderQueue>,
    mut ctx: RenderContext,
) {
    let Some(request) = &gpu.request else { return };
    let status = *request.receipt.lock().unwrap();
    if status == Status::Complete { return; }
    let (target, view, visible, settings, programs, background) = view.into_inner();
    let state = &mut *state;
    let result = (|| -> Result<Status, &'static str> {
        if let Status::Failed(message) = status { return Err(message); }
        if state.frozen.as_ref().is_none_or(|f| f.generation != gpu.generation) {
            if request.reveal.is_some() || status != Status::Pending {
                return Err("captured stage was lost before reveal");
            }
            if let Some((previous, receipt)) = &request.interrupted {
                let prior_status = *receipt.lock().unwrap();
                if let Status::Failed(error) = prior_status { return Err(error); }
                if prior_status != Status::Complete {
                    let previous = state.frozen.as_mut().filter(|f| f.generation == *previous)
                        .ok_or("interrupted composition has no presented stage")?;
                    if let Some(shown) = previous.presented.take() {
                        previous.stage = shown;
                        previous.view = previous.stage.view();
                        previous.groups = [None, None];
                    }
                    previous.stage.hold(target, &mut ctx)?;
                    previous.generation = gpu.generation;
                    return Ok(Status::Captured);
                }
            }
            state.frozen = Some(Frozen::capture(gpu.generation, target, &mut ctx)?);
            return Ok(Status::Captured);
        }
        let frozen = state.frozen.as_mut().expect("capture installed");
        let Some(reveal) = &request.reveal else {
            frozen.stage.hold(target, &mut ctx)?;
            return Ok(Status::Captured);
        };
        let pipeline = state.pipeline.get_or_insert_with(|| BlendPipeline::new(&server, ctx.render_device()));
        let id = pipeline.specialize(target.main_texture_format(), &fullscreen, &cache);
        let mask = match &reveal.mask {
            None => None,
            Some(handle) => match images.get(handle.id()) {
                Some(mask) => Some(mask),
                None if matches!(server.load_state(handle.id()), LoadState::Failed(_)) => {
                    return Err("stage dissolve mask failed to load");
                }
                None => {
                    frozen.stage.hold(target, &mut ctx)?;
                    return Ok(Status::Pending);
                }
            },
        };
        if !pipeline_ready(&cache, id, &server)? {
            frozen.stage.hold(target, &mut ctx)?;
            return Ok(Status::Pending);
        }
        let endpoint = reveal.progress == 1.0;
        let destination_ready = !(status == Status::Pending || endpoint)
            || (gpu.destination_ready()
                && draws.ready(view, visible, &cache, &server)?
                && draws.effects_ready(target, settings, programs, background, &cache, &server)?);
        if status == Status::Pending && !destination_ready {
            frozen.stage.hold(target, &mut ctx)?;
            return Ok(Status::Pending);
        }
        if endpoint && !destination_ready {
            if let Some(shown) = &frozen.presented {
                shown.hold(target, &mut ctx)?;
            } else {
                frozen.stage.hold(target, &mut ctx)?;
            }
            return Ok(Status::RevealReady);
        }
        frozen.stage.check_target(target)?;
        let compiled = cache.get_render_pipeline(id).expect("pipeline ready");
        let mode = mask.map_or(Ok(0.0), mask_mode)?;
        blend(frozen, target, mask, mode, reveal, pipeline, compiled, &cache, &queue, &mut ctx);
        if reveal.progress > 0.0 && !(endpoint && destination_ready) {
            if let Some(shown) = &frozen.presented {
                shown.copy_from(target, &mut ctx)?;
            } else {
                frozen.presented = Some(FrozenStage::capture(target, &mut ctx)?);
            }
        }
        // An independently changing destination can demand another material
        // at the endpoint. Keep showing live progress, but do not complete
        // the operation until that actual resolved destination has drawn.
        Ok(if endpoint && destination_ready { Status::Complete } else { Status::RevealReady })
    })();
    // Keep a valid freeze even on load/compile failure until the owner
    // cancels. Do not expose a partially assembled destination on this frame.
    if result.is_err() && let Some(frozen) = &state.frozen
        && frozen.generation == gpu.generation
    {
        let _ = frozen.stage.hold(target, &mut ctx);
    }
    state.outcome = Some(result.unwrap_or_else(Status::Failed));
}

#[allow(clippy::too_many_arguments)]
fn blend(frozen: &mut Frozen, target: &ViewTarget, mask: Option<&GpuImage>, mode: f32, reveal: &Reveal,
    pipeline: &BlendPipeline, compiled: &RenderPipeline, cache: &PipelineCache, queue: &RenderQueue, ctx: &mut RenderContext) {
    let settings = Vec4::new(reveal.progress, reveal.softness, mode, 0.0);
    if frozen.uniform.buffer().is_none() || *frozen.uniform.get() != settings {
        frozen.uniform.set(settings);
        frozen.uniform.write_buffer(ctx.render_device(), queue);
    }
    // No flip before readiness: a missing mask or shader must leave the actual
    // frozen pixels visible rather than exposing the live scene for one frame.
    let write = target.post_process_write();
    let rule = mask.map_or(&frozen.view, |m| &m.texture_view);
    let index = frozen.groups.iter().position(|g| g.as_ref().is_some_and(|(scene, mask, _)| *scene == write.source.id() && *mask == rule.id())).unwrap_or_else(|| {
        let index = frozen.next_group;
        frozen.next_group ^= 1;
        let group = ctx.render_device().create_bind_group("hiraku_stage_reveal", &cache.get_bind_group_layout(&pipeline.layout),
            &BindGroupEntries::sequential((&frozen.view, write.source, rule, &frozen.uniform, &pipeline.sampler)));
        frozen.groups[index] = Some((write.source.id(), rule.id(), group));
        index
    });
    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
        label: Some("hiraku_stage_reveal"), color_attachments: &[Some(RenderPassColorAttachment {
            view: write.destination, depth_slice: None, resolve_target: None, ops: Operations::default(),
        })], depth_stencil_attachment: None, timestamp_writes: None, occlusion_query_set: None, multiview_mask: None,
    });
    pass.set_pipeline(compiled);
    pass.set_bind_group(0, &frozen.groups[index].as_ref().unwrap().2, &[]);
    pass.draw(0..3, 0..1);
}

pub(super) fn acknowledge(gpu: Res<CompositionGpu>, mut state: ResMut<StagePass>) {
    let Some(request) = &gpu.request else {
        if state.frozen.is_some() { state.frozen = None; }
        return;
    };
    let outcome = state.outcome.take().unwrap_or(Status::Failed("stage camera did not render"));
    let mut receipt = request.receipt.lock().unwrap();
    if !matches!(*receipt, Status::Failed(_) | Status::Complete) {
        *receipt = outcome;
    }
    if *receipt == Status::Complete {
        state.frozen = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    #[test]
    fn missing_stage_is_a_failure_not_a_completed_capture() {
        let mut world = World::new();
        let mut gpu = CompositionGpu::default();
        gpu.capture();
        world.insert_resource(gpu);
        world.init_resource::<StagePass>();
        world.run_system_once(acknowledge).unwrap();
        assert_eq!(
            world.resource::<CompositionGpu>().status(),
            Status::Failed("stage camera did not render")
        );
    }

    #[test]
    fn clock_reaching_endpoint_does_not_acknowledge_a_frame() {
        let mut world = World::new();
        let mut gpu = CompositionGpu::default();
        gpu.capture();
        world.insert_resource(gpu);
        world.init_resource::<StagePass>();
        world.resource_mut::<StagePass>().outcome = Some(Status::Captured);
        world.run_system_once(acknowledge).unwrap();
        world.resource_mut::<CompositionGpu>().reveal(None, 0.0);
        world.resource_mut::<StagePass>().outcome = Some(Status::RevealReady);
        world.run_system_once(acknowledge).unwrap();
        world.resource_mut::<CompositionGpu>().set_progress(1.0);
        assert_eq!(world.resource::<CompositionGpu>().status(), Status::RevealReady);
        world.resource_mut::<StagePass>().outcome = Some(Status::Complete);
        world.run_system_once(acknowledge).unwrap();
        assert_eq!(world.resource::<CompositionGpu>().status(), Status::Complete);
    }
}
