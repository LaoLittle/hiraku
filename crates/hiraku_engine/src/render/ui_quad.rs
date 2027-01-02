//! Affine projected images in the normal Bevy UI pass (including back-face UVs).
use crate::effect::program::EffectUniform;
use bevy::{
    ecs::system::SystemParamItem,
    prelude::*,
    render::{
        render_resource::{
            AsBindGroup, AsBindGroupError, BindGroupBuilder, BindGroupLayout,
            BindGroupLayoutEntry, BindingType, BufferBindingType, BufferInitDescriptor,
            BufferUsages, RenderPipelineDescriptor, ShaderStages, UnpreparedBindingResource,
        },
        renderer::RenderDevice,
    },
    shader::ShaderRef,
    ui_render::{
        UiMaterialPlugin,
        ui_material::{UiMaterial, UiMaterialKey},
    },
};

pub(crate) const UI_QUAD_CUSTOM_UNIFORM_BINDING: u32 = 10;
#[cfg(test)]
pub(crate) const UI_QUAD_POINTER_BINDING: u32 = 11;
pub(crate) const DEFAULT_UI_POINTER: Vec4 = crate::input::INACTIVE_POINTER_UNIFORM;

pub(crate) fn custom_uniform_layout_entry() -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding: UI_QUAD_CUSTOM_UNIFORM_BINDING,
        visibility: ShaderStages::FRAGMENT,
        ty: BindingType::Buffer {
            ty: BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

pub(crate) fn register(app: &mut App) {
    bevy::asset::embedded_asset!(app, "shaders/ui_quad.wesl");
    app.add_plugins(UiMaterialPlugin::<UiQuadMaterial>::default());
}

#[derive(AsBindGroup)]
pub(crate) struct UiQuadBindings {
    #[uniform(14)]
    image_uv_rect: Vec4,
    #[uniform(15)]
    sampling: UVec4,
    #[uniform(0)]
    color: LinearRgba,
    #[uniform(1)]
    uv_u: Vec4,
    #[uniform(2)]
    uv_v: Vec4,
    #[texture(3)]
    #[sampler(4)]
    image: Handle<Image>,
    #[uniform(5)]
    parameters: Vec4,
    #[uniform(6)]
    clock: Vec4,
    #[texture(7)]
    texture1: Handle<Image>,
    #[texture(8)]
    texture2: Handle<Image>,
    #[texture(9)]
    texture3: Handle<Image>,
    #[uniform(11)]
    pointer: Vec4,
}

#[derive(Asset, TypePath, Debug, Clone)]
pub(crate) struct UiQuadMaterial {
    pub image_uv_rect: Vec4,
    pub image_pixel_rect: Option<Rect>,
    pub sampling: UVec4,
    pub color: LinearRgba,
    /// Rows of the mapping from bounding-box UV to image UV.
    pub uv_u: Vec4,
    pub uv_v: Vec4,
    pub image: Handle<Image>,
    pub parameters: Vec4,
    pub clock: Vec4,
    pub texture1: Handle<Image>,
    pub texture2: Handle<Image>,
    pub texture3: Handle<Image>,
    pub pointer: Vec4,
    pub custom_uniform: Option<EffectUniform>,
    pub shader: Option<Handle<Shader>>,
    pub blend: crate::ui::UiShaderBlend,
    pub alpha_blend: crate::ui::UiShaderAlphaBlend,
}

impl AsBindGroup for UiQuadMaterial {
    type Data = UiQuadKey;
    type Param = <UiQuadBindings as AsBindGroup>::Param;

    fn label() -> &'static str {
        "hiraku_ui_quad"
    }

    fn bind_group_data(&self) -> Self::Data {
        self.into()
    }

    fn bind_group_layout_entries(
        device: &RenderDevice,
        force_no_bindless: bool,
    ) -> Vec<BindGroupLayoutEntry> {
        let mut entries = UiQuadBindings::bind_group_layout_entries(device, force_no_bindless);
        entries.push(custom_uniform_layout_entry());
        entries
    }

    fn build_bind_group(
        &self,
        layout: &BindGroupLayout,
        device: &RenderDevice,
        param: &mut SystemParamItem<'_, '_, Self::Param>,
        force_no_bindless: bool,
        output: &mut BindGroupBuilder,
    ) -> Result<(), AsBindGroupError> {
        let color = if self.sampling.w != 0 {
            let srgb = bevy::color::Srgba::from(self.color);
            LinearRgba::new(srgb.red, srgb.green, srgb.blue, srgb.alpha)
        } else {
            self.color
        };
        UiQuadBindings {
            image_uv_rect: self.image_uv_rect,
            sampling: self.sampling,
            color,
            uv_u: self.uv_u,
            uv_v: self.uv_v,
            image: self.image.clone(),
            parameters: self.parameters,
            clock: self.clock,
            texture1: self.texture1.clone(),
            texture2: self.texture2.clone(),
            texture3: self.texture3.clone(),
            pointer: self.pointer,
        }
        .build_bind_group(layout, device, param, force_no_bindless, output)?;
        let default_bytes = [0u8; 16];
        let contents = self
            .custom_uniform
            .as_ref()
            .map_or(&default_bytes[..], EffectUniform::bytes);
        let buffer = device.create_buffer_with_data(&BufferInitDescriptor {
            label: Some("hiraku_ui_quad_custom_uniform"),
            contents,
            usage: BufferUsages::UNIFORM,
        });
        output.push((
            UI_QUAD_CUSTOM_UNIFORM_BINDING,
            UnpreparedBindingResource::Buffer(buffer),
        ));
        Ok(())
    }
}

/// Synchronizes the canonical canvas pointer uniform (`@group(1) @binding(11)`) onto custom-shader
/// `UiQuadMaterial` assets only (`material.shader.is_some()`), requesting a redraw strictly when
/// at least one custom-shader material's `pointer` value changed.
pub(crate) fn sync_ui_quad_pointer(
    pointer_state: Option<Res<crate::input::CanvasPointerState>>,
    materials: Option<ResMut<Assets<UiQuadMaterial>>>,
    mut redraw: crate::redraw::Redraw,
) {
    let Some(mut materials) = materials else {
        return;
    };
    let target = pointer_state
        .as_deref()
        .map_or(DEFAULT_UI_POINTER, crate::input::CanvasPointerState::shader_vec4);
    let updates: Vec<AssetId<UiQuadMaterial>> = materials
        .iter()
        .filter_map(|(id, material)| {
            (material.shader.is_some() && material.pointer != target).then_some(id)
        })
        .collect();
    if updates.is_empty() {
        return;
    }
    for id in updates {
        if let Some(mut material) = materials.get_mut(id) {
            material.pointer = target;
        }
    }
    redraw.request();
}

pub(crate) fn image_uv_rect(rect: Option<Rect>, image_size: Vec2) -> Vec4 {
    if image_size.x <= 0. || image_size.y <= 0. {
        return Vec4::ZERO;
    }
    rect.map_or(Vec4::new(0., 0., 1., 1.), |rect| {
        let min = rect.min / image_size;
        let max = rect.max / image_size;
        Vec4::new(min.x, min.y, max.x, max.y)
    })
}
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct UiQuadKey(
    Option<Handle<Shader>>,
    crate::ui::UiShaderBlend,
    crate::ui::UiShaderAlphaBlend,
);
impl From<&UiQuadMaterial> for UiQuadKey {
    fn from(material: &UiQuadMaterial) -> Self {
        Self(
            material.shader.clone(),
            material.blend,
            material.alpha_blend,
        )
    }
}
impl UiMaterial for UiQuadMaterial {
    fn fragment_shader() -> ShaderRef {
        "embedded://hiraku_engine/render/shaders/ui_quad.wesl".into()
    }
    fn specialize(descriptor: &mut RenderPipelineDescriptor, key: UiMaterialKey<Self>) {
        if key.bind_group_data.1 == crate::ui::UiShaderBlend::Additive {
            use bevy::render::render_resource::{
                BlendComponent, BlendFactor, BlendOperation, BlendState,
            };
            let component = BlendComponent {
                src_factor: BlendFactor::SrcAlpha,
                dst_factor: BlendFactor::One,
                operation: BlendOperation::Add,
            };
            if let Some(fragment) = &mut descriptor.fragment {
                for target in fragment.targets.iter_mut().flatten() {
                    target.blend = Some(BlendState {
                        color: component,
                        alpha: component,
                    });
                }
            }
        }
        if key.bind_group_data.1 == crate::ui::UiShaderBlend::Multiply {
            use bevy::render::render_resource::{
                BlendComponent, BlendFactor, BlendOperation, BlendState,
            };
            if let Some(fragment) = &mut descriptor.fragment {
                for target in fragment.targets.iter_mut().flatten() {
                    target.blend = Some(BlendState {
                        color: BlendComponent {
                            src_factor: BlendFactor::Dst,
                            dst_factor: BlendFactor::Zero,
                            operation: BlendOperation::Add,
                        },
                        alpha: BlendComponent {
                            src_factor: BlendFactor::Zero,
                            dst_factor: BlendFactor::One,
                            operation: BlendOperation::Add,
                        },
                    });
                }
            }
        }
        if key.bind_group_data.2 != crate::ui::UiShaderAlphaBlend::Inherit {
            if let Some(fragment) = &mut descriptor.fragment {
                for target in fragment.targets.iter_mut().flatten() {
                    let blend = target
                        .blend
                        .get_or_insert(bevy::render::render_resource::BlendState::ALPHA_BLENDING);
                    blend.alpha = alpha_blend_component(key.bind_group_data.2, blend.alpha);
                }
            }
        }
        if let Some(shader) = key.bind_group_data.0 {
            if let Some(fragment) = &mut descriptor.fragment {
                fragment.shader = shader;
                fragment.entry_point = Some("main".into());
            }
        }
    }
}

fn alpha_blend_component(
    mode: crate::ui::UiShaderAlphaBlend,
    inherited: bevy::render::render_resource::BlendComponent,
) -> bevy::render::render_resource::BlendComponent {
    use crate::ui::UiShaderAlphaBlend;
    use bevy::render::render_resource::{BlendComponent, BlendFactor, BlendOperation};
    let (src_factor, dst_factor) = match mode {
        UiShaderAlphaBlend::Inherit => return inherited,
        UiShaderAlphaBlend::Over => (BlendFactor::One, BlendFactor::OneMinusSrcAlpha),
        UiShaderAlphaBlend::Replace => (BlendFactor::One, BlendFactor::Zero),
        UiShaderAlphaBlend::Preserve => (BlendFactor::Zero, BlendFactor::One),
        UiShaderAlphaBlend::Additive => (BlendFactor::One, BlendFactor::One),
    };
    BlendComponent {
        src_factor,
        dst_factor,
        operation: BlendOperation::Add,
    }
}

#[derive(Component)]
pub(crate) struct UiShaderAssets(pub Vec<Handle<Shader>>);

#[derive(Component)]
pub(crate) struct UiImageAssets(pub Vec<Handle<Image>>);

#[derive(Component)]
pub(crate) struct UiShaderSource {
    pub shader: Handle<Shader>,
    pub textures: Vec<Handle<Image>>,
    pub keys: Vec<crate::ui::UiShaderKeyframe>,
    pub blend: crate::ui::UiShaderBlend,
    pub alpha_blend: crate::ui::UiShaderAlphaBlend,
    pub custom_uniform: Option<EffectUniform>,
}
pub(crate) fn valid_shader_keys(keys: &[crate::ui::UiShaderKeyframe]) -> bool {
    use crate::ui::UiShaderKeyframe::At;
    !keys.is_empty()
        && keys
            .iter()
            .all(|&At(t, x, y, z, w)| t >= 0. && [t, x, y, z, w].iter().all(|v| v.is_finite()))
        && keys.windows(2).all(|pair| {
            let At(a, ..) = pair[0];
            let At(b, ..) = pair[1];
            a < b
        })
}
pub(crate) fn shader_parameters(keys: &[crate::ui::UiShaderKeyframe], time: f64) -> Vec4 {
    use crate::ui::UiShaderKeyframe::At;
    let index = keys
        .partition_point(|&At(t, ..)| t <= time)
        .saturating_sub(1);
    let At(t, x, y, z, w) = keys[index];
    let a = Vec4::new(x as f32, y as f32, z as f32, w as f32);
    if let Some(&At(t1, x, y, z, w)) = keys.get(index + 1) {
        a.lerp(
            Vec4::new(x as f32, y as f32, z as f32, w as f32),
            ((time - t) / (t1 - t)).clamp(0., 1.) as f32,
        )
    } else {
        a
    }
}

/// Degenerate edge-on quads are invisible; do not divide by a near-zero area.
pub(crate) fn projection(origin: Vec2, u: Vec2, v: Vec2) -> (Rect, Vec4, Vec4) {
    let points = [origin, origin + u, origin + v, origin + u + v];
    let min = points
        .into_iter()
        .fold(Vec2::splat(f32::INFINITY), Vec2::min);
    let max = points
        .into_iter()
        .fold(Vec2::splat(f32::NEG_INFINITY), Vec2::max);
    let bounds = Rect::from_corners(min, max);
    let det = u.perp_dot(v);
    if det.abs() < 1e-5 {
        return (bounds, Vec4::new(0., 0., -1., 0.), Vec4::ZERO);
    }
    let inverse = Mat2::from_cols(u, v).inverse();
    let offset = inverse * (min - origin);
    let matrix = inverse * Mat2::from_diagonal(bounds.size());
    (
        bounds,
        Vec4::new(matrix.x_axis.x, matrix.y_axis.x, offset.x, 0.),
        Vec4::new(matrix.x_axis.y, matrix.y_axis.y, offset.y, 0.),
    )
}

/// Recovers the projected quad's local edge lengths `(|u|, |v|)` from its AABB
/// size and `UiQuadMaterial`'s `(uv_u, uv_v)` affine UV rows so `.contentFit`
/// cropping uses quad-local aspect rather than the rotated AABB aspect (R2-P2-8).
pub(crate) fn projected_local_size(avail_box: Vec2, uv_u: Vec4, uv_v: Vec4) -> Vec2 {
    let matrix = Mat2::from_cols(Vec2::new(uv_u.x, uv_v.x), Vec2::new(uv_u.y, uv_v.y));
    let det = matrix.determinant();
    if !det.is_finite() || det.abs() < 1e-6 {
        return avail_box;
    }
    let local = Mat2::from_diagonal(avail_box) * matrix.inverse();
    let size = Vec2::new(local.x_axis.length(), local.y_axis.length());
    if size.x.is_finite() && size.y.is_finite() && size.x > 0.0 && size.y > 0.0 {
        size
    } else {
        avail_box
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn projected_image_preserves_atlas_region_without_changing_local_uvs() {
        assert_eq!(
            image_uv_rect(
                Some(Rect::from_corners(
                    Vec2::new(128., 0.),
                    Vec2::new(256., 128.)
                )),
                Vec2::splat(256.)
            ),
            Vec4::new(0.5, 0., 1., 0.5)
        );
        assert_eq!(
            image_uv_rect(None, Vec2::splat(256.)),
            Vec4::new(0., 0., 1., 1.)
        );
        assert_eq!(image_uv_rect(Some(Rect::default()), Vec2::ZERO), Vec4::ZERO);
    }

    #[test]
    fn alpha_policy_is_independent_from_color_blending() {
        use crate::ui::UiShaderAlphaBlend;
        use bevy::render::render_resource::{BlendComponent, BlendFactor, BlendOperation};
        let inherited = BlendComponent {
            src_factor: BlendFactor::SrcAlpha,
            dst_factor: BlendFactor::One,
            operation: BlendOperation::Add,
        };
        assert_eq!(
            alpha_blend_component(UiShaderAlphaBlend::Inherit, inherited),
            inherited
        );
        let replace = alpha_blend_component(UiShaderAlphaBlend::Replace, inherited);
        assert_eq!(replace.src_factor, BlendFactor::One);
        assert_eq!(replace.dst_factor, BlendFactor::Zero);
        let preserve = alpha_blend_component(UiShaderAlphaBlend::Preserve, inherited);
        assert_eq!(preserve.src_factor, BlendFactor::Zero);
        assert_eq!(preserve.dst_factor, BlendFactor::One);
        let over = alpha_blend_component(UiShaderAlphaBlend::Over, inherited);
        assert_eq!(over.src_factor, BlendFactor::One);
        assert_eq!(over.dst_factor, BlendFactor::OneMinusSrcAlpha);
    }

    #[test]
    fn shader_parameter_tracks_validate_and_interpolate() {
        use crate::ui::UiShaderKeyframe::At;
        let keys = [At(0., 0., 2., 4., 6.), At(2., 2., 4., 6., 8.)];
        assert!(valid_shader_keys(&keys));
        assert_eq!(shader_parameters(&keys, 1.), Vec4::new(1., 3., 5., 7.));
        assert_eq!(shader_parameters(&keys, 9.), Vec4::new(2., 4., 6., 8.));
        assert!(!valid_shader_keys(&[]));
        assert!(!valid_shader_keys(&[keys[1], keys[0]]));
        assert!(!valid_shader_keys(&[At(0., f64::NAN, 0., 0., 0.)]));
    }

    #[test]
    fn projected_uv_preserves_shear_and_reflection() {
        for (u, v) in [
            (Vec2::new(30., 5.), Vec2::new(8., 20.)),
            (Vec2::new(-30., 5.), Vec2::new(8., 20.)),
        ] {
            let origin = Vec2::new(80., 90.);
            let (bounds, a, b) = projection(origin, u, v);
            for uv in [Vec2::ZERO, Vec2::X, Vec2::Y, Vec2::ONE] {
                let q = (origin + u * uv.x + v * uv.y - bounds.min) / bounds.size();
                let actual = Vec2::new(a.x * q.x + a.y * q.y + a.z, b.x * q.x + b.y * q.y + b.z);
                assert!(actual.abs_diff_eq(uv, 1e-5));
            }
        }
        let (_, a, _) = projection(Vec2::ZERO, Vec2::ZERO, Vec2::Y);
        assert_eq!(a.z, -1.);
    }

    #[test]
    fn r2_p2_8_projected_local_size_recovers_rotated_edge_lengths_from_square_aabb() {
        // A 200x100 quad rotated by 45 degrees has a square AABB (~212.13x212.13),
        // yet `projected_local_size` must recover the local 200x100 dimensions.
        let angle = std::f32::consts::FRAC_PI_4;
        let (s, c) = angle.sin_cos();
        let u = Vec2::new(200.0 * c, 200.0 * s);
        let v = Vec2::new(-100.0 * s, 100.0 * c);
        let (bounds, uv_u, uv_v) = projection(Vec2::new(10.0, 20.0), u, v);
        assert!(
            (bounds.width() - bounds.height()).abs() < 1e-3,
            "expected square AABB for 45-deg rotated rectangle, got {:?}",
            bounds.size()
        );
        let local = projected_local_size(bounds.size(), uv_u, uv_v);
        assert!(
            local.abs_diff_eq(Vec2::new(200.0, 100.0), 1e-3),
            "expected local (200, 100), got {local:?}"
        );

        // Identity mapping returns avail_box unchanged.
        let id = projected_local_size(
            Vec2::new(320.0, 180.0),
            Vec4::new(1.0, 0.0, 0.0, 0.0),
            Vec4::new(0.0, 1.0, 0.0, 0.0),
        );
        assert!(id.abs_diff_eq(Vec2::new(320.0, 180.0), 1e-4));

        // Degenerate zero-determinant UV falls back to avail_box without NaN/Inf.
        let fallback = projected_local_size(Vec2::new(64.0, 32.0), Vec4::ZERO, Vec4::ZERO);
        assert_eq!(fallback, Vec2::new(64.0, 32.0));
    }

    #[test]
    fn bind_group_layout_entries_include_custom_uniform_at_binding_10() {
        let entry = custom_uniform_layout_entry();
        assert_eq!(entry.binding, 10);
        assert_eq!(entry.visibility, ShaderStages::FRAGMENT);
        assert_eq!(
            entry.ty,
            BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            }
        );
        assert_eq!(entry.count, None);

        let Ok(render_resources) = std::panic::catch_unwind(|| {
            let settings = bevy::render::settings::WgpuSettings::default();
            let backends = settings
                .backends
                .unwrap_or(bevy::render::settings::Backends::all());
            futures_lite::future::block_on(bevy::render::renderer::initialize_renderer(
                backends, None, &settings,
            ))
        }) else {
            return;
        };
        let render_device = &render_resources.0;
        let base_entries = UiQuadBindings::bind_group_layout_entries(render_device, true);
        let entries = UiQuadMaterial::bind_group_layout_entries(render_device, true);
        assert_eq!(&entries[..base_entries.len()], base_entries.as_slice());

        let mut bindings: Vec<u32> = entries.iter().map(|e| e.binding).collect();
        bindings.sort_unstable();
        assert_eq!(bindings, vec![0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 14, 15]);

        let custom = entries
            .iter()
            .find(|e| e.binding == UI_QUAD_CUSTOM_UNIFORM_BINDING)
            .expect("binding 10 must be present");
        assert_eq!(*custom, entry);

        let pointer = entries
            .iter()
            .find(|e| e.binding == UI_QUAD_POINTER_BINDING)
            .expect("binding 11 (pointer) must be present");
        assert_eq!(
            pointer.ty,
            BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: std::num::NonZeroU64::new(16),
            }
        );
    }

    fn test_ui_quad_material(shader: Option<Handle<Shader>>) -> UiQuadMaterial {
        UiQuadMaterial {
            image_uv_rect: Vec4::new(0., 0., 1., 1.),
            image_pixel_rect: None,
            sampling: UVec4::ZERO,
            color: LinearRgba::WHITE,
            uv_u: Vec4::X,
            uv_v: Vec4::Y,
            image: Handle::default(),
            parameters: Vec4::ZERO,
            clock: Vec4::ZERO,
            texture1: Handle::default(),
            texture2: Handle::default(),
            texture3: Handle::default(),
            pointer: DEFAULT_UI_POINTER,
            custom_uniform: None,
            shader,
            blend: crate::ui::UiShaderBlend::Alpha,
            alpha_blend: crate::ui::UiShaderAlphaBlend::Inherit,
        }
    }

    #[test]
    fn custom_shader_quad_syncs_pointer_and_requests_redraw_only_on_change() {
        use crate::input::{
            CanvasPointerState, HirakuPointerId, HirakuPointerInput, HirakuPointerPhase,
            bridge_virtual_pointers,
        };
        use bevy::{ecs::message::MessageCursor, window::RequestRedraw};

        let mut app = App::new();
        app.init_resource::<bevy::picking::pointer::PointerMap>()
            .init_resource::<CanvasPointerState>()
            .init_resource::<Assets<UiQuadMaterial>>()
            .insert_resource(crate::HirakuCanvas::new(
                Handle::default(),
                UVec2::new(1280, 720),
            ))
            .insert_resource(crate::HirakuInputTarget(Handle::default()))
            .add_message::<HirakuPointerInput>()
            .add_message::<crate::input::HirakuScrollInput>()
            .add_message::<bevy::picking::pointer::PointerInput>()
            .add_message::<bevy::picking::events::PointerScroll>()
            .add_message::<RequestRedraw>()
            .add_systems(First, bridge_virtual_pointers)
            .add_systems(Update, sync_ui_quad_pointer);

        let custom_shader = Handle::<Shader>::default();
        let mat_handle = app
            .world_mut()
            .resource_mut::<Assets<UiQuadMaterial>>()
            .add(test_ui_quad_material(Some(custom_shader)));
        let mut redraws = MessageCursor::<RequestRedraw>::default();

        // Initial idle frame: already matches DEFAULT_UI_POINTER -> zero redraws.
        app.update();
        assert_eq!(
            app.world()
                .resource::<Assets<UiQuadMaterial>>()
                .get(&mat_handle)
                .unwrap()
                .pointer,
            Vec4::new(-1.0, -1.0, 0.0, 0.0)
        );
        assert_eq!(
            redraws
                .read(app.world().resource::<Messages<RequestRedraw>>())
                .count(),
            0
        );

        let send = |app: &mut App, pointer: HirakuPointerId, uv: Vec2, phase: HirakuPointerPhase| {
            app.world_mut()
                .write_message(HirakuPointerInput { pointer, uv, phase });
        };

        // 1. Move onto canvas -> (u, v, 0, 1)
        send(
            &mut app,
            HirakuPointerId::Pointer(0),
            Vec2::new(0.25, 0.75),
            HirakuPointerPhase::Move,
        );
        app.update();
        assert_eq!(
            app.world()
                .resource::<Assets<UiQuadMaterial>>()
                .get(&mat_handle)
                .unwrap()
                .pointer,
            Vec4::new(0.25, 0.75, 0.0, 1.0)
        );
        assert!(
            redraws
                .read(app.world().resource::<Messages<RequestRedraw>>())
                .count()
                > 0
        );

        // Idle frame with unchanged pointer -> zero redraws!
        app.update();
        assert_eq!(
            redraws
                .read(app.world().resource::<Messages<RequestRedraw>>())
                .count(),
            0,
            "idle frame with unchanged pointer must emit zero redraw requests"
        );

        // 2. Press -> (u, v, 1, 1)
        send(
            &mut app,
            HirakuPointerId::Pointer(0),
            Vec2::new(0.25, 0.75),
            HirakuPointerPhase::Press,
        );
        app.update();
        assert_eq!(
            app.world()
                .resource::<Assets<UiQuadMaterial>>()
                .get(&mat_handle)
                .unwrap()
                .pointer,
            Vec4::new(0.25, 0.75, 1.0, 1.0)
        );
        assert!(
            redraws
                .read(app.world().resource::<Messages<RequestRedraw>>())
                .count()
                > 0
        );

        // 3. Move while pressed -> (0.5, 0.4, 1, 1)
        send(
            &mut app,
            HirakuPointerId::Pointer(0),
            Vec2::new(0.5, 0.4),
            HirakuPointerPhase::Move,
        );
        app.update();
        assert_eq!(
            app.world()
                .resource::<Assets<UiQuadMaterial>>()
                .get(&mat_handle)
                .unwrap()
                .pointer,
            Vec4::new(0.5, 0.4, 1.0, 1.0)
        );
        let _ = redraws
            .read(app.world().resource::<Messages<RequestRedraw>>())
            .count();

        // 4. Release on canvas -> (0.5, 0.4, 0, 1)
        send(
            &mut app,
            HirakuPointerId::Pointer(0),
            Vec2::new(0.5, 0.4),
            HirakuPointerPhase::Release,
        );
        app.update();
        assert_eq!(
            app.world()
                .resource::<Assets<UiQuadMaterial>>()
                .get(&mat_handle)
                .unwrap()
                .pointer,
            Vec4::new(0.5, 0.4, 0.0, 1.0)
        );
        assert!(
            redraws
                .read(app.world().resource::<Messages<RequestRedraw>>())
                .count()
                > 0
        );

        // 5. Leave canvas (`Cancel` with out-of-bounds UV) -> (-1, -1, 0, 0)
        send(
            &mut app,
            HirakuPointerId::Pointer(0),
            Vec2::splat(-1.0),
            HirakuPointerPhase::Cancel,
        );
        app.update();
        assert_eq!(
            app.world()
                .resource::<Assets<UiQuadMaterial>>()
                .get(&mat_handle)
                .unwrap()
                .pointer,
            Vec4::new(-1.0, -1.0, 0.0, 0.0)
        );
        assert!(
            redraws
                .read(app.world().resource::<Messages<RequestRedraw>>())
                .count()
                > 0
        );

        // 6. Subsequent idle frame -> zero redraws!
        app.update();
        assert_eq!(
            redraws
                .read(app.world().resource::<Messages<RequestRedraw>>())
                .count(),
            0
        );

        // 7. Touch press -> (u, v, 1, 1), touch release -> (-1, -1, 0, 0) (no hover after lift)
        send(
            &mut app,
            HirakuPointerId::Touch(1),
            Vec2::new(0.6, 0.2),
            HirakuPointerPhase::Press,
        );
        app.update();
        assert_eq!(
            app.world()
                .resource::<Assets<UiQuadMaterial>>()
                .get(&mat_handle)
                .unwrap()
                .pointer,
            Vec4::new(0.6, 0.2, 1.0, 1.0)
        );
        send(
            &mut app,
            HirakuPointerId::Touch(1),
            Vec2::new(0.6, 0.2),
            HirakuPointerPhase::Release,
        );
        app.update();
        assert_eq!(
            app.world()
                .resource::<Assets<UiQuadMaterial>>()
                .get(&mat_handle)
                .unwrap()
                .pointer,
            Vec4::new(-1.0, -1.0, 0.0, 0.0)
        );
    }

    #[test]
    fn builtin_quad_does_not_update_pointer_or_request_redraw_on_pointer_movement() {
        use crate::input::{CanvasPointerState, HirakuPointerId, HirakuPointerInput, HirakuPointerPhase};
        use bevy::{ecs::message::MessageCursor, window::RequestRedraw};

        let mut app = App::new();
        app.init_resource::<CanvasPointerState>()
            .init_resource::<Assets<UiQuadMaterial>>()
            .add_message::<RequestRedraw>()
            .add_systems(Update, sync_ui_quad_pointer);

        let builtin_handle = app
            .world_mut()
            .resource_mut::<Assets<UiQuadMaterial>>()
            .add(test_ui_quad_material(None));
        let mut redraws = MessageCursor::<RequestRedraw>::default();

        for (uv, phase) in [
            (Vec2::new(0.1, 0.2), HirakuPointerPhase::Move),
            (Vec2::new(0.3, 0.4), HirakuPointerPhase::Press),
            (Vec2::new(0.5, 0.6), HirakuPointerPhase::Release),
            (Vec2::splat(-1.0), HirakuPointerPhase::Cancel),
        ] {
            app.world_mut()
                .resource_mut::<CanvasPointerState>()
                .apply_sample(HirakuPointerInput {
                    pointer: HirakuPointerId::Pointer(0),
                    uv,
                    phase,
                });
            app.update();
            assert_eq!(
                app.world()
                    .resource::<Assets<UiQuadMaterial>>()
                    .get(&builtin_handle)
                    .unwrap()
                    .pointer,
                DEFAULT_UI_POINTER,
                "built-in shader: None quad must never mutate pointer"
            );
            assert_eq!(
                redraws
                    .read(app.world().resource::<Messages<RequestRedraw>>())
                    .count(),
                0,
                "built-in shader: None quad must never request redraw on pointer movement"
            );
        }
    }
}
