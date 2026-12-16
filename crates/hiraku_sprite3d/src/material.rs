use crate::{BlendMode, MAX_LAYERS, MaskMode, Sprite3d, SpriteLayer};
use bevy::{
    mesh::MeshVertexBufferLayoutRef,
    pbr::{Material, MaterialPipeline, MaterialPipelineKey},
    prelude::*,
    render::render_resource::{
        AsBindGroup, RenderPipelineDescriptor, ShaderType, SpecializedMeshPipelineError,
    },
    shader::ShaderRef,
};

#[derive(Clone, Copy, Debug, Default, ShaderType)]
pub struct LayerUniform {
    rect: Vec4,
    bounds: Vec4,
    tint: Vec4,
    // blend, mask mode (0 none / 1 read / 2 write / 3 visible write), reference, cutoff
    modes: Vec4,
    flip: Vec4,
}

#[derive(Clone, Debug, ShaderType)]
pub struct SpriteUniform {
    clip_bounds: Vec4,
    clip_axes: Vec4,
    tint: Vec4,
    backface_tint: Vec4,
    dissolve: Vec4,
    blur: Vec4,
    overlay: Vec4,
    grade: Vec4,
    count: UVec4,
    layers: [LayerUniform; MAX_LAYERS],
}

#[derive(Asset, TypePath, AsBindGroup, Clone, Debug)]
pub struct Sprite3dMaterial {
    #[uniform(3)]
    pub sampling: UVec4,
    #[uniform(0)]
    pub(crate) uniform: SpriteUniform,
    #[texture(1)]
    #[sampler(2)]
    pub image: Option<Handle<Image>>,
    #[texture(4)]
    #[sampler(5)]
    pub dissolve_image: Option<Handle<Image>>,
    #[texture(6)]
    #[sampler(7)]
    pub clip_image: Option<Handle<Image>>,
}

impl Sprite3dMaterial {
    /// Resolve layout assets without altering the authoring component.
    pub fn from_sprite(
        sprite: &Sprite3d,
        atlases: &Assets<TextureAtlasLayout>,
    ) -> Result<Self, crate::Sprite3dError> {
        let rects = sprite.resolve_rects(atlases)?;
        Ok(Self::from_resolved(sprite, &rects))
    }
    pub(crate) fn from_resolved(sprite: &Sprite3d, rects: &[Option<Rect>; MAX_LAYERS]) -> Self {
        let mut layers = [LayerUniform::default(); MAX_LAYERS];
        let fallback = [SpriteLayer::default()];
        let source = if sprite.layers.is_empty() {
            &fallback[..]
        } else {
            &sprite.layers
        };
        for ((out, layer), rect) in layers.iter_mut().zip(source).zip(rects) {
            let (mode, reference, cutoff) = match layer.mask {
                MaskMode::None => (0, 0, 0.0),
                MaskMode::Read(reference) => (1, reference, 0.0),
                MaskMode::StencilWrite {
                    reference,
                    cutoff,
                    visible,
                } => (if visible { 5 } else { 4 }, reference, cutoff),
                MaskMode::Write {
                    reference,
                    cutoff,
                    visible,
                } => (if visible { 3 } else { 2 }, reference, cutoff),
            };
            *out = LayerUniform {
                rect: rect.map_or(Vec4::ZERO, |r| r.min.extend(r.width()).extend(r.height())),
                bounds: layer
                    .bounds
                    .min
                    .extend(layer.bounds.width())
                    .extend(layer.bounds.height()),
                tint: layer.color.to_linear().to_f32_array().into(),
                modes: Vec4::new(
                    if layer.blend == BlendMode::Multiply {
                        1.0
                    } else {
                        0.0
                    },
                    mode as f32,
                    reference as f32,
                    cutoff,
                ),
                flip: Vec4::new(
                    layer.flip_x as u8 as f32,
                    layer.flip_y as u8 as f32,
                    layer.crossfade.map(|p| p.clamp(0.0, 1.0)).unwrap_or(-1.0),
                    0.0,
                ),
            };
        }
        Self {
            image: sprite.image.clone(),
            dissolve_image: sprite.dissolve.as_ref().map(|mask| mask.image.clone()),
            clip_image: sprite.clip_mask.clone(),
            sampling: UVec4::ZERO,
            uniform: SpriteUniform {
                clip_bounds: sprite
                    .clip
                    .map_or(Vec4::ZERO, |clip| clip.shader_parameters()[0]),
                clip_axes: sprite.clip.map_or(Vec4::ZERO, |clip| {
                    let mut axes = clip.shader_parameters()[1];
                    axes.w = if sprite.clip_mask.is_some() { 1.0 } else { 0.0 };
                    axes
                }),
                tint: sprite.color.to_linear().to_f32_array().into(),
                backface_tint: sprite.backface_color.to_linear().to_f32_array().into(),
                dissolve: sprite.dissolve.as_ref().map_or(Vec4::ZERO, |mask| {
                    Vec4::new(
                        mask.progress,
                        mask.softness,
                        mask.canvas_size.x,
                        mask.canvas_size.y,
                    )
                }),
                count: UVec4::new(source.len() as u32, 0, 0, 0),
                blur: {
                    let size = sprite.custom_size.unwrap_or(Vec2::ZERO);
                    Vec4::new(sprite.blur, size.x, size.y, 0.0)
                },
                overlay: sprite.color_grade.overlay.into(),
                grade: Vec4::new(
                    sprite.color_grade.brightness,
                    sprite.color_grade.contrast,
                    0.0,
                    0.0,
                ),
                layers,
            },
        }
    }
}

impl TryFrom<&Sprite3d> for Sprite3dMaterial {
    type Error = crate::Sprite3dError;
    fn try_from(sprite: &Sprite3d) -> Result<Self, Self::Error> {
        Self::from_sprite(sprite, &Assets::default())
    }
}

impl Material for Sprite3dMaterial {
    fn fragment_shader() -> ShaderRef {
        "embedded://hiraku_sprite3d/sprite3d.wesl".into()
    }
    fn alpha_mode(&self) -> AlphaMode {
        AlphaMode::Premultiplied
    }
    fn enable_shadows() -> bool {
        false
    }
    fn specialize(
        _: &MaterialPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _: &MeshVertexBufferLayoutRef,
        _: MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        descriptor.primitive.cull_mode = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blur_uses_composed_quad_coordinates_without_altering_layer_alpha() {
        let sprite = Sprite3d {
            blur: 6.0,
            custom_size: Some(Vec2::new(400.0, 600.0)),
            layers: vec![SpriteLayer {
                color: Color::linear_rgba(1.0, 1.0, 1.0, 0.5),
                ..default()
            }],
            ..default()
        };
        let material = Sprite3dMaterial::try_from(&sprite).expect("valid blur");
        assert_eq!(material.uniform.blur, Vec4::new(6.0, 400.0, 600.0, 0.0));
        assert_eq!(material.uniform.layers[0].tint.w, 0.5);
    }

    #[test]
    fn natural_size_blur_retains_radius_for_shader_dimension_resolution() {
        let material = Sprite3dMaterial::try_from(&Sprite3d {
            blur: 4.0,
            ..default()
        })
        .expect("natural-size blur");
        assert_eq!(material.uniform.blur, Vec4::new(4.0, 0.0, 0.0, 0.0));
    }

    #[test]
    fn screen_rule_applies_after_layer_composition() {
        let mask = Handle::<Image>::default();
        let sprite = Sprite3d {
            dissolve: Some(crate::SpriteDissolve {
                image: mask.clone(),
                softness: 0.25,
                canvas_size: Vec2::new(1920.0, 1080.0),
                progress: 0.5,
            }),
            ..default()
        };
        let material = Sprite3dMaterial::try_from(&sprite).expect("valid rule");
        assert_eq!(material.dissolve_image, Some(mask));
        assert_eq!(
            material.uniform.dissolve,
            Vec4::new(0.5, 0.25, 1920.0, 1080.0)
        );
    }

    #[test]
    fn crossfade_progress_is_separate_from_intrinsic_opacity() {
        let sprite = Sprite3d {
            layers: vec![
                SpriteLayer::default(),
                SpriteLayer {
                    color: Color::linear_rgba(1.0, 0.0, 0.0, 0.4),
                    crossfade: Some(0.5),
                    ..default()
                },
            ],
            ..default()
        };
        let material = Sprite3dMaterial::try_from(&sprite).expect("valid crossfade");
        assert_eq!(material.uniform.layers[0].flip.z, -1.0);
        assert_eq!(material.uniform.layers[1].flip.z, 0.5);
        assert_eq!(material.uniform.layers[1].tint.w, 0.4);
    }

    #[test]
    fn overall_opacity_does_not_modify_layer_or_mask_alpha() {
        let sprite = Sprite3d {
            color: Color::linear_rgba(1.0, 1.0, 1.0, 0.25),
            layers: vec![SpriteLayer {
                color: Color::linear_rgba(0.2, 0.4, 0.8, 0.375),
                mask: MaskMode::Write {
                    reference: 1,
                    cutoff: 0.1,
                    visible: true,
                },
                ..default()
            }],
            ..default()
        };
        let material = Sprite3dMaterial::try_from(&sprite).expect("valid material");
        assert_eq!(material.uniform.tint.w, 0.25);
        assert_eq!(material.uniform.layers[0].tint.w, 0.375);
        assert_eq!(
            material.uniform.layers[0].modes,
            Vec4::new(0.0, 3.0, 1.0, 0.1)
        );
        assert_eq!(material.alpha_mode(), AlphaMode::Premultiplied);
    }

    #[test]
    fn color_grade_populates_overlay_and_light_uniforms_and_validates_bounds() {
        let sprite = Sprite3d {
            color_grade: crate::SpriteColorGrade {
                overlay: [0.435, 0.247, 0.247, 0.75],
                brightness: -0.1,
                contrast: -0.25,
            },
            ..default()
        };
        let material = Sprite3dMaterial::try_from(&sprite).expect("valid color grade");
        assert_eq!(material.uniform.overlay, Vec4::new(0.435, 0.247, 0.247, 0.75));
        assert_eq!(material.uniform.grade, Vec4::new(-0.1, -0.25, 0.0, 0.0));
        assert!(Sprite3dMaterial::try_from(&Sprite3d {
            color_grade: crate::SpriteColorGrade {
                overlay: [0.0, 0.0, 0.0, 1.5],
                ..default()
            },
            ..default()
        })
        .is_err());
        assert!(Sprite3dMaterial::try_from(&Sprite3d {
            color_grade: crate::SpriteColorGrade {
                contrast: -1.5,
                ..default()
            },
            ..default()
        })
        .is_err());
    }
}
