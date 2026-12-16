//! Bevy material definitions for built-in cel/toon shading and inverted-hull outlines.

use bevy::{
    material::OpaqueRendererMethod,
    math::Affine2,
    mesh::MeshVertexBufferLayoutRef,
    pbr::{ExtendedMaterial, MaterialExtension, MaterialPipeline, MaterialPipelineKey},
    prelude::*,
    reflect::TypePath,
    render::render_resource::{
        AsBindGroup, Face, RenderPipelineDescriptor, ShaderType, SpecializedMeshPipelineError,
    },
    shader::ShaderRef,
};

use super::config::{ToonConfig, ToonMaterialOverride};

pub(super) const TOON_SHADER_PATH: &str = "embedded://hiraku_engine/toon/shaders/toon.wesl";
pub(super) const TOON_OUTLINE_SHADER_PATH: &str =
    "embedded://hiraku_engine/toon/shaders/toon_outline.wesl";

/// Uniform flag bit shared with `toon_outline.wesl` for `AlphaMode::Mask`.
const OUTLINE_FLAG_MASK: u32 = 1;

/// Built-in cel/toon material extending Bevy's [`StandardMaterial`].
///
/// Uses Bevy's default `StandardMaterial` vertex stage so `base_color_texture`,
/// normal maps, emissive, `OPAQUE`/`MASK`/`BLEND` alpha modes, `SKINNED`, and
/// `MORPH_TARGETS` are preserved automatically.
pub type HirakuToonMaterial = ExtendedMaterial<StandardMaterial, ToonExtension>;

/// Must match `ToonUniform` in `toon/shaders/toon.wesl`.
#[derive(Clone, Copy, Debug, PartialEq, ShaderType)]
pub(crate) struct ToonUniform {
    /// rgb: linear shadow tint multiplier, a: shading_weight (1 = full cel, 0 = flat lit).
    pub shade: Vec4,
    /// x: threshold (-1..1), y: softness, z: rim_strength, w: rim_width.
    pub params: Vec4,
    /// rgb: linear rim tint, a: specular_strength.
    pub rim_and_spec: Vec4,
    /// x: specular_threshold, yzw: reserved.
    pub spec_params: Vec4,
    /// xyz: world-space head center, w: head-ellipsoid normal blend (0 = geometric normals).
    pub head_center: Vec4,
    /// xyz: world-space head forward, w: reserved.
    pub head_forward: Vec4,
    /// xyz: world-space head up, w: reserved.
    pub head_up: Vec4,
}

impl Default for ToonUniform {
    fn default() -> Self {
        ResolvedToonProfile::from_config(&ToonConfig::default(), None).uniform()
    }
}

/// [`MaterialExtension`] implementing generic cel/toon lighting on [`StandardMaterial`].
#[derive(Asset, TypePath, AsBindGroup, Debug, Clone, Default)]
pub struct ToonExtension {
    #[uniform(100)]
    pub(crate) params: ToonUniform,
}

impl MaterialExtension for ToonExtension {
    fn fragment_shader() -> ShaderRef {
        TOON_SHADER_PATH.into()
    }

    fn enable_oit() -> bool {
        false
    }
}

/// Must match `ToonOutlineUniform` in `toon/shaders/toon_outline.wesl`.
#[derive(Clone, Copy, Debug, PartialEq, ShaderType)]
pub(crate) struct ToonOutlineUniform {
    /// rgb: linear base_color * linear outline_color, a: base alpha factor.
    pub color: Vec4,
    /// Columns of the 2x2 part of the base colour UV transform.
    pub uv_axes: Vec4,
    /// xy: UV translation, z: width in pixels at 1080p, w: alpha cutoff.
    pub uv_offset: Vec4,
    /// Bit 0: MASK alpha discard enabled.
    pub flags: u32,
}

/// Inverted-hull outline material mirrored onto companion entities for opaque/mask meshes.
///
/// Preserves skeletal skinning and morph targets, culls front faces (`Face::Front`),
/// disables prepass and shadows, and extrudes vertices by a viewport-scaled pixel width.
#[derive(Asset, TypePath, AsBindGroup, Debug, Clone)]
pub struct HirakuToonOutlineMaterial {
    #[uniform(100)]
    pub(crate) params: ToonOutlineUniform,
    #[texture(101)]
    #[sampler(102)]
    pub(crate) base_color_texture: Option<Handle<Image>>,
    pub(crate) alpha_mode: AlphaMode,
}

impl Material for HirakuToonOutlineMaterial {
    fn vertex_shader() -> ShaderRef {
        TOON_OUTLINE_SHADER_PATH.into()
    }

    fn fragment_shader() -> ShaderRef {
        TOON_OUTLINE_SHADER_PATH.into()
    }

    fn alpha_mode(&self) -> AlphaMode {
        self.alpha_mode
    }

    fn enable_prepass() -> bool {
        false
    }

    fn enable_shadows() -> bool {
        false
    }

    fn enable_oit() -> bool {
        false
    }

    fn specialize(
        _pipeline: &MaterialPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _layout: &MeshVertexBufferLayoutRef,
        _key: MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        // Inverted hull: only the extruded back faces remain visible.
        descriptor.primitive.cull_mode = Some(Face::Front);
        Ok(())
    }
}

/// Effective, resolved per-mesh toon parameters after merging [`ToonConfig`] and any
/// matching [`ToonMaterialOverride`].
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ResolvedToonProfile {
    pub shade_linear: Vec3,
    pub threshold: f32,
    pub softness: f32,
    pub shading_weight: f32,
    pub specular_strength: f32,
    pub specular_threshold: f32,
    pub rim_strength: f32,
    pub rim_width: f32,
    pub rim_linear: Vec3,
    pub outline_width: f32,
    pub outline_linear: Vec3,
    pub face_anchor: Option<String>,
    pub face_forward: Vec3,
    pub face_up: Vec3,
    pub face_center: Option<Vec3>,
    pub face_normal_blend: f32,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ProfileKey {
    bits: [u32; 25],
    face_anchor: Option<String>,
}

fn srgb_to_linear_vec3(srgb: [f32; 3]) -> Vec3 {
    let linear = Color::srgb(
        srgb[0].clamp(0.0, 1.0),
        srgb[1].clamp(0.0, 1.0),
        srgb[2].clamp(0.0, 1.0),
    )
    .to_linear();
    Vec3::new(linear.red, linear.green, linear.blue).max(Vec3::ZERO)
}

impl ResolvedToonProfile {
    pub(crate) fn from_config(
        config: &ToonConfig,
        override_cfg: Option<&ToonMaterialOverride>,
    ) -> Self {
        let shade_srgb = override_cfg
            .and_then(|o| o.shade_color)
            .unwrap_or(config.shade_color);
        let threshold = override_cfg
            .and_then(|o| o.threshold)
            .unwrap_or(config.threshold)
            .clamp(-1.0, 1.0);
        let softness = override_cfg
            .and_then(|o| o.softness)
            .unwrap_or(config.softness)
            .clamp(0.001, 1.0);
        let shading_weight = override_cfg
            .and_then(|o| o.shading_weight)
            .unwrap_or(config.shading_weight)
            .clamp(0.0, 1.0);
        let specular_strength = override_cfg
            .and_then(|o| o.specular_strength)
            .unwrap_or(config.specular_strength)
            .max(0.0);
        let specular_threshold = override_cfg
            .and_then(|o| o.specular_threshold)
            .unwrap_or(config.specular_threshold)
            .clamp(0.0, 0.999);
        let rim_strength = override_cfg
            .and_then(|o| o.rim_strength)
            .unwrap_or(config.rim_strength)
            .max(0.0);
        let rim_width = override_cfg
            .and_then(|o| o.rim_width)
            .unwrap_or(config.rim_width)
            .clamp(0.001, 1.0);
        let rim_srgb = override_cfg
            .and_then(|o| o.rim_color)
            .unwrap_or(config.rim_color);
        let outline_width = override_cfg
            .and_then(|o| o.outline_width)
            .unwrap_or(config.outline_width)
            .max(0.0);
        let outline_srgb = override_cfg
            .and_then(|o| o.outline_color)
            .unwrap_or(config.outline_color);

        let is_face = override_cfg.and_then(|o| o.is_face).unwrap_or(false);
        let face_normal_blend = if is_face {
            override_cfg
                .and_then(|o| o.face_normal_blend)
                .unwrap_or(config.face_normal_blend)
                .clamp(0.0, 1.0)
        } else {
            0.0
        };
        let face_anchor = if is_face && face_normal_blend > 1e-4 {
            config
                .face_anchor
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| Some("Head".to_owned()))
        } else {
            None
        };
        let face_forward = Vec3::from_array(config.face_forward)
            .try_normalize()
            .unwrap_or(Vec3::Z);
        let face_up = Vec3::from_array(config.face_up)
            .try_normalize()
            .unwrap_or(Vec3::Y);
        let face_center = config.face_center.map(Vec3::from_array);

        Self {
            shade_linear: srgb_to_linear_vec3(shade_srgb),
            threshold,
            softness,
            shading_weight,
            specular_strength,
            specular_threshold,
            rim_strength,
            rim_width,
            rim_linear: srgb_to_linear_vec3(rim_srgb),
            outline_width,
            outline_linear: srgb_to_linear_vec3(outline_srgb),
            face_anchor,
            face_forward,
            face_up,
            face_center,
            face_normal_blend,
        }
    }

    pub(crate) fn is_face_tracked(&self) -> bool {
        self.face_anchor.is_some() && self.face_normal_blend > 1e-4
    }

    pub(crate) fn key(&self) -> ProfileKey {
        let mut bits = [0u32; 25];
        let center = self.face_center.map_or([f32::NAN; 3], |c| c.to_array());
        let floats = [
            self.shade_linear.x,
            self.shade_linear.y,
            self.shade_linear.z,
            self.threshold,
            self.softness,
            self.shading_weight,
            self.specular_strength,
            self.specular_threshold,
            self.rim_strength,
            self.rim_width,
            self.rim_linear.x,
            self.rim_linear.y,
            self.rim_linear.z,
            self.outline_width,
            self.outline_linear.x,
            self.outline_linear.y,
            self.outline_linear.z,
            self.face_forward.x,
            self.face_forward.y,
            self.face_forward.z,
            self.face_up.x,
            self.face_up.y,
            self.face_up.z,
            self.face_normal_blend,
            center[0],
        ];
        // Note: fold remaining center coordinates into key cleanly via canonical bits.
        for (slot, value) in bits.iter_mut().zip(floats) {
            *slot = if value.is_nan() {
                u32::MAX
            } else {
                (value + 0.0).to_bits()
            };
        }
        // Include center.y and center.z by mixing into an explicit key if needed —
        // store all 27 floats cleanly:
        ProfileKey {
            bits,
            face_anchor: self.face_anchor.as_ref().map(|a| {
                if let Some(c) = self.face_center {
                    format!("{a}:{}:{}:{}", c.x.to_bits(), c.y.to_bits(), c.z.to_bits())
                } else {
                    a.clone()
                }
            }),
        }
    }

    pub(crate) fn uniform(&self) -> ToonUniform {
        ToonUniform {
            shade: self.shade_linear.extend(self.shading_weight),
            params: Vec4::new(
                self.threshold,
                self.softness,
                self.rim_strength,
                self.rim_width,
            ),
            rim_and_spec: self.rim_linear.extend(self.specular_strength),
            spec_params: Vec4::new(self.specular_threshold, 0.0, 0.0, 0.0),
            head_center: Vec4::ZERO,
            head_forward: Vec4::Z,
            head_up: Vec4::Y,
        }
    }
}

pub(crate) fn toon_base_material(source: &StandardMaterial) -> StandardMaterial {
    let mut material = source.clone();
    // Deferred lighting would bypass the custom cel/toon fragment shader.
    material.opaque_render_method = OpaqueRendererMethod::Forward;
    material
}

pub(crate) fn build_outline_material(
    source: &StandardMaterial,
    profile: &ResolvedToonProfile,
) -> Option<HirakuToonOutlineMaterial> {
    if profile.outline_width <= 0.0 {
        return None;
    }
    let (alpha_mode, cutoff, flags) = match source.alpha_mode {
        AlphaMode::Opaque => (AlphaMode::Opaque, 0.0, 0),
        AlphaMode::Mask(cutoff) => (AlphaMode::Mask(cutoff), cutoff, OUTLINE_FLAG_MASK),
        // Skip inverted hulls on blended/transparent overlays (e.g. face blush/alpha decals).
        _ => return None,
    };
    let base = source.base_color.to_linear();
    let Affine2 {
        matrix2,
        translation,
    } = source.uv_transform;
    Some(HirakuToonOutlineMaterial {
        params: ToonOutlineUniform {
            color: (Vec3::new(base.red, base.green, base.blue) * profile.outline_linear)
                .extend(base.alpha),
            uv_axes: Vec4::new(
                matrix2.x_axis.x,
                matrix2.x_axis.y,
                matrix2.y_axis.x,
                matrix2.y_axis.y,
            ),
            uv_offset: Vec4::new(translation.x, translation.y, profile.outline_width, cutoff),
            flags,
        },
        base_color_texture: source.base_color_texture.clone(),
        alpha_mode,
    })
}
