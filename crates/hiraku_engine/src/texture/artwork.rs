//! Authoring semantics, separate from decoded channel layout.
use bevy::{prelude::*, render::extract_resource::ExtractResourcePlugin};
use hiraku_sprite3d::sampling::{
    ImageSampling, color_mode, color_mode_for_target, effective_image_format,
};
use serde::Deserialize;

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum TextureType {
    #[default]
    Color,
    Mask,
    Data,
}
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum ColorSpace {
    Srgb,
    Linear,
}
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TextureMetadata {
    #[serde(default)]
    pub(crate) texture_type: TextureType,
    pub(crate) color_space: Option<ColorSpace>,
}
impl TextureMetadata {
    pub(crate) fn canonical(self) -> Self {
        let color_space = if self.texture_type == TextureType::Data {
            ColorSpace::Linear
        } else {
            self.color_space
                .unwrap_or(if self.texture_type == TextureType::Color {
                    ColorSpace::Srgb
                } else {
                    ColorSpace::Linear
                })
        };
        Self {
            color_space: Some(color_space),
            ..self
        }
    }
    #[cfg(test)]
    pub(crate) fn mode(self, format: bevy::render::render_resource::TextureFormat) -> u32 {
        self.mode_for_blend_space(format, crate::BlendSpace::Linear)
    }

    pub(crate) fn mode_for_blend_space(
        self,
        format: bevy::render::render_resource::TextureFormat,
        blend_space: crate::BlendSpace,
    ) -> u32 {
        let srgb = self
            .color_space
            .unwrap_or(if self.texture_type == TextureType::Color {
                ColorSpace::Srgb
            } else {
                ColorSpace::Linear
            })
            == ColorSpace::Srgb;
        if self.texture_type == TextureType::Data {
            return if format.is_srgb() { 5 } else { 0 };
        }
        if self.texture_type == TextureType::Mask && !srgb {
            return color_mode(format, false);
        }
        color_mode_for_target(format, srgb, blend_space.is_srgb())
    }
}
pub(crate) struct ArtworkPlugin;
impl Plugin for ArtworkPlugin {
    fn build(&self, app: &mut App) {
        app.register_asset_loader(super::composite::CompositeTextureLoader)
            .init_resource::<ImageSampling>()
            .add_plugins(ExtractResourcePlugin::<ImageSampling>::default())
            .add_systems(
                PostUpdate,
                (update_metadata, sync_materials)
                    .chain()
                    .after(crate::render::world_sprite::sync_world_sprites)
                    .after(hiraku_sprite3d::Sprite3dSync)
                    .before(hiraku_sprite3d::ImageSamplingSync),
            );
        crate::render::color_ui::install(app);
    }
}
fn update_metadata(
    images: Res<Assets<Image>>,
    server: Res<AssetServer>,
    catalog: Option<Res<super::TextureCatalog>>,
    canvas: Option<Res<crate::HirakuCanvas>>,
    extended: Option<Res<crate::display::ExtendedCanvas>>,
    blend_space: Option<Res<crate::BlendSpace>>,
    mut sampling: ResMut<ImageSampling>,
) {
    let space = blend_space.as_deref().copied().unwrap_or_default();
    let srgb_blend = space.is_srgb();
    let canvas_changed = canvas.as_ref().is_some_and(|c| c.is_changed())
        || extended.as_ref().is_some_and(|e| e.is_changed());
    if !images.is_changed()
        && !catalog.as_ref().is_some_and(|c| c.is_changed())
        && !canvas_changed
        && sampling.1 == srgb_blend
    {
        return;
    }
    let canvas_id = canvas.as_ref().map(|c| c.image.id());
    let extended_id = extended.as_ref().map(|e| e.source.image.id());
    let mut next = std::collections::HashMap::new();
    for (id, image) in images.iter() {
        if Some(id) == canvas_id || Some(id) == extended_id {
            continue;
        }
        let metadata = server
            .get_path(id)
            .and_then(|path| {
                let key = path.to_string();
                catalog
                    .as_ref()
                    .and_then(|c| c.0.as_ref())
                    .and_then(|data| data.metadata.get(&key))
                    .copied()
            })
            .unwrap_or_default();
        next.insert(
            id,
            metadata.mode_for_blend_space(effective_image_format(image), space),
        );
    }
    if sampling.0 != next || sampling.1 != srgb_blend {
        sampling.0 = next;
        sampling.1 = srgb_blend;
    }
}
fn sync_materials(
    images: Res<Assets<Image>>,
    sampling: Res<ImageSampling>,
    mut world: ResMut<Assets<crate::render::world_sprite::WorldSpriteMaterial>>,
    mut alpha: ResMut<Assets<crate::render::character_part::AlphaMaskMaterial>>,
    mut multiply: ResMut<Assets<crate::render::character_part::MultiplyMaterial>>,
    mut rule: ResMut<Assets<crate::effect::transition::RuleTransitionMaterial>>,
    mut custom: ResMut<Assets<crate::effect::custom::CustomScreenEffectMaterial>>,
    mut ui: ResMut<Assets<crate::render::ui_quad::UiQuadMaterial>>,
) {
    let mode = |image: &Handle<Image>| sampling.mode(image, &images);
    let srgb_flag = sampling.blend_space_flag();
    macro_rules! sync {
        ($assets:ident, $m:ident, $value:expr) => {{
            let updates: Vec<_> = $assets
                .iter()
                .filter_map(|(id, $m)| {
                    let value = $value;
                    ($m.sampling != value).then_some((id, value))
                })
                .collect();
            for (id, value) in updates {
                if let Some(mut m) = $assets.get_mut(id) {
                    m.sampling = value;
                }
            }
        }};
    }
    // `sampling.y` carries the stage blend equation selected by `.blend(...)`;
    // `sampling.w` carries the project-level `BlendSpace` (`0` = Linear, `1` = Srgb).
    sync!(
        world,
        m,
        UVec4::new(
            m.image.as_ref().map_or(0, mode),
            m.blend_mode.shader_code(),
            0,
            srgb_flag
        )
    );
    sync!(
        alpha,
        m,
        UVec4::new(mode(&m.texture), mode(&m.mask_texture), 0, srgb_flag)
    );
    sync!(multiply, m, UVec4::new(mode(&m.texture), 0, 0, srgb_flag));
    sync!(
        rule,
        m,
        UVec4::new(mode(&m.from_texture), mode(&m.to_texture), 0, srgb_flag)
    );
    sync!(
        custom,
        m,
        UVec4::new(mode(&m.source_texture), mode(&m.target_texture), 0, srgb_flag)
    );
    // An upload can finish after a projected image's last keyframe. Sampling
    // and atlas bounds belong to the current image, not the animation clock.
    let updates: Vec<_> = ui.iter().filter_map(|(id, m)| {
        let sampling = UVec4::new(mode(&m.image), 0, 0, srgb_flag);
        let uv = images.get(&m.image).map_or(Vec4::ZERO, |image| {
            crate::render::ui_quad::image_uv_rect(m.image_pixel_rect, image.size_f32())
        });
        (m.sampling != sampling || m.image_uv_rect != uv).then_some((id, sampling, uv))
    }).collect();
    for (id, sampling, uv) in updates {
        if let Some(mut material) = ui.get_mut(id) {
            material.sampling = sampling;
            material.image_uv_rect = uv;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::render::render_resource::TextureFormat;
    #[test]
    fn metadata_defaults_and_data_semantics_are_explicit() {
        assert_eq!(
            TextureMetadata::default().canonical(),
            TextureMetadata {
                texture_type: TextureType::Color,
                color_space: Some(ColorSpace::Srgb)
            }
            .canonical()
        );
        for (text, mode) in [
            (".{}", 2),
            (".{ textureType: \"color\", colorSpace: \"linear\" }", 4),
            (".{ textureType: \"mask\" }", 4),
            (".{ textureType: \"data\" }", 0),
        ] {
            let metadata: TextureMetadata = hiraku_script::hson::from_str(text).expect("metadata");
            assert_eq!(metadata.mode(TextureFormat::Rg8Unorm), mode);
        }
        assert!(
            hiraku_script::hson::from_str::<TextureMetadata>(".{ textureType: \"unknown\" }")
                .is_err()
        );
    }
    #[test]
    fn sync_materials_preserves_world_sprite_blend_mode() {
        use crate::render::world_sprite::{
            PictureBlendMode, WorldSprite, WorldSpriteMaterial, world_sprite_render_components,
        };
        let mut app = App::new();
        app.init_resource::<Assets<Image>>()
            .init_resource::<ImageSampling>()
            .init_resource::<Assets<WorldSpriteMaterial>>()
            .init_resource::<Assets<crate::render::character_part::AlphaMaskMaterial>>()
            .init_resource::<Assets<crate::render::character_part::MultiplyMaterial>>()
            .init_resource::<Assets<crate::effect::transition::RuleTransitionMaterial>>()
            .init_resource::<Assets<crate::effect::custom::CustomScreenEffectMaterial>>()
            .init_resource::<Assets<crate::render::ui_quad::UiQuadMaterial>>()
            .add_systems(Update, sync_materials);
        let handles: Vec<_> = [
            PictureBlendMode::Normal,
            PictureBlendMode::Multiply,
            PictureBlendMode::Screen,
            PictureBlendMode::Add,
        ]
        .into_iter()
        .map(|blend_mode| {
            let mut sprite = WorldSprite::from_color(Color::WHITE, Vec2::splat(4.0));
            sprite.blend_mode = blend_mode;
            let mut meshes = Assets::<Mesh>::default();
            let world = app.world_mut();
            let mut materials = world.resource_mut::<Assets<WorldSpriteMaterial>>();
            let (_, material) =
                world_sprite_render_components(&sprite, &mut meshes, &mut materials);
            // A stale sampling mode must be repaired by sync without
            // zeroing the blend equation stored in `y`.
            materials.get_mut(&material.0).expect("material").sampling.x = 7;
            (blend_mode, material.0)
        })
        .collect();
        app.update();
        app.update();
        let materials = app.world().resource::<Assets<WorldSpriteMaterial>>();
        for (blend_mode, handle) in handles {
            let material = materials.get(&handle).expect("material");
            assert_eq!(material.sampling.x, 0, "no image samples as mode 0");
            assert_eq!(
                material.sampling.y,
                blend_mode.shader_code(),
                "{blend_mode:?} must survive sync_materials"
            );
        }
        assert_eq!(PictureBlendMode::Multiply.shader_code(), 2);
        assert_eq!(PictureBlendMode::Screen.shader_code(), 3);
    }

    #[test]
    fn sampling_metadata_never_expands_source_pixels() {
        let image = Image::new_fill(
            bevy::render::render_resource::Extent3d {
                width: 2,
                height: 1,
                depth_or_array_layers: 1,
            },
            bevy::render::render_resource::TextureDimension::D2,
            &[128, 96],
            TextureFormat::Rg8Unorm,
            default(),
        );
        assert_eq!(
            TextureMetadata::default().mode(image.texture_descriptor.format),
            2
        );
        assert_eq!(image.data.as_deref(), Some([128, 96, 128, 96].as_slice()));
        assert_eq!(image.texture_descriptor.format, TextureFormat::Rg8Unorm);
    }

    #[test]
    fn texture_metadata_modes_adapt_to_linear_and_srgb_blend_spaces() {
        let color_srgb = TextureMetadata::default();
        assert_eq!(
            color_srgb.mode_for_blend_space(TextureFormat::Rgba8UnormSrgb, crate::BlendSpace::Linear),
            0
        );
        assert_eq!(
            color_srgb.mode_for_blend_space(TextureFormat::Rgba8UnormSrgb, crate::BlendSpace::Srgb),
            5
        );
        assert_eq!(
            color_srgb.mode_for_blend_space(TextureFormat::Rg8Unorm, crate::BlendSpace::Linear),
            2
        );
        assert_eq!(
            color_srgb.mode_for_blend_space(TextureFormat::Rg8Unorm, crate::BlendSpace::Srgb),
            4
        );

        let color_linear = TextureMetadata {
            texture_type: TextureType::Color,
            color_space: Some(ColorSpace::Linear),
        };
        assert_eq!(
            color_linear.mode_for_blend_space(TextureFormat::Rgba8Unorm, crate::BlendSpace::Linear),
            0
        );
        assert_eq!(
            color_linear.mode_for_blend_space(TextureFormat::Rgba8Unorm, crate::BlendSpace::Srgb),
            5
        );
        assert_eq!(
            color_linear.mode_for_blend_space(TextureFormat::Rgba8UnormSrgb, crate::BlendSpace::Linear),
            5
        );
        assert_eq!(
            color_linear.mode_for_blend_space(TextureFormat::Rgba8UnormSrgb, crate::BlendSpace::Srgb),
            8
        );

        // Non-color masks and data textures keep raw coverage/data semantics regardless of BlendSpace.
        let mask_linear = TextureMetadata {
            texture_type: TextureType::Mask,
            color_space: None,
        };
        assert_eq!(
            mask_linear.mode_for_blend_space(TextureFormat::R8Unorm, crate::BlendSpace::Linear),
            3
        );
        assert_eq!(
            mask_linear.mode_for_blend_space(TextureFormat::R8Unorm, crate::BlendSpace::Srgb),
            3
        );

        let data_meta = TextureMetadata {
            texture_type: TextureType::Data,
            color_space: None,
        };
        assert_eq!(
            data_meta.mode_for_blend_space(TextureFormat::Rgba8UnormSrgb, crate::BlendSpace::Linear),
            5
        );
        assert_eq!(
            data_meta.mode_for_blend_space(TextureFormat::Rgba8UnormSrgb, crate::BlendSpace::Srgb),
            5
        );
        assert_eq!(
            data_meta.mode_for_blend_space(TextureFormat::Rgba8Unorm, crate::BlendSpace::Srgb),
            0
        );
    }

    #[test]
    fn update_metadata_and_sync_materials_propagate_blend_space_switches_and_skip_canvas() {
        use crate::render::world_sprite::{
            WorldSprite, WorldSpriteMaterial, world_sprite_render_components,
        };

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Image>()
            .init_resource::<ImageSampling>()
            .insert_resource(crate::BlendSpace::Linear)
            .init_resource::<Assets<WorldSpriteMaterial>>()
            .init_resource::<Assets<crate::render::character_part::AlphaMaskMaterial>>()
            .init_resource::<Assets<crate::render::character_part::MultiplyMaterial>>()
            .init_resource::<Assets<crate::effect::transition::RuleTransitionMaterial>>()
            .init_resource::<Assets<crate::effect::custom::CustomScreenEffectMaterial>>()
            .init_resource::<Assets<crate::render::ui_quad::UiQuadMaterial>>()
            .add_systems(Update, (update_metadata, sync_materials).chain());

        let (canvas_image, sprite_image, offscreen_target) = {
            let mut images = app.world_mut().resource_mut::<Assets<Image>>();
            let canvas = images.add(crate::render::camera::new_canvas_target_image(64, 64));
            let sprite = images.add(Image::new_fill(
                bevy::render::render_resource::Extent3d {
                    width: 4,
                    height: 4,
                    depth_or_array_layers: 1,
                },
                bevy::render::render_resource::TextureDimension::D2,
                &[128, 128, 128, 128],
                TextureFormat::Rgba8UnormSrgb,
                default(),
            ));
            let offscreen = images.add(crate::render::camera::new_canvas_target_image(32, 32));
            (canvas, sprite, offscreen)
        };
        app.insert_resource(crate::HirakuCanvas {
            image: canvas_image.clone(),
            size: UVec2::splat(64),
        });

        let mat_handle = {
            let sprite = WorldSprite::from_image(sprite_image.clone());
            let mut meshes = Assets::<Mesh>::default();
            let mut materials = app
                .world_mut()
                .resource_mut::<Assets<WorldSpriteMaterial>>();
            world_sprite_render_components(&sprite, &mut meshes, &mut materials)
                .1
                .0
        };

        app.update();
        {
            let sampling = app.world().resource::<ImageSampling>();
            assert!(!sampling.is_srgb_blend());
            assert!(!sampling.0.contains_key(&canvas_image.id()));
            assert_eq!(sampling.0.get(&sprite_image.id()).copied(), Some(0));
            assert_eq!(sampling.0.get(&offscreen_target.id()).copied(), Some(0));
            let mat = app
                .world()
                .resource::<Assets<WorldSpriteMaterial>>()
                .get(&mat_handle)
                .expect("world sprite material");
            assert_eq!(mat.sampling.x, 0);
            assert_eq!(mat.sampling.w, 0);
        }

        // Switch active BlendSpace to Srgb (simulating hot project switch).
        *app.world_mut().resource_mut::<crate::BlendSpace>() = crate::BlendSpace::Srgb;
        app.update();
        {
            let sampling = app.world().resource::<ImageSampling>();
            assert!(sampling.is_srgb_blend());
            assert!(!sampling.0.contains_key(&canvas_image.id()));
            assert_eq!(sampling.0.get(&sprite_image.id()).copied(), Some(5));
            assert_eq!(sampling.0.get(&offscreen_target.id()).copied(), Some(5));
            let mat = app
                .world()
                .resource::<Assets<WorldSpriteMaterial>>()
                .get(&mat_handle)
                .expect("world sprite material");
            assert_eq!(mat.sampling.x, 5);
            assert_eq!(mat.sampling.w, 1);
        }

        // Switch back to Linear.
        *app.world_mut().resource_mut::<crate::BlendSpace>() = crate::BlendSpace::Linear;
        app.update();
        {
            let sampling = app.world().resource::<ImageSampling>();
            assert!(!sampling.is_srgb_blend());
            assert_eq!(sampling.0.get(&sprite_image.id()).copied(), Some(0));
            let mat = app
                .world()
                .resource::<Assets<WorldSpriteMaterial>>()
                .get(&mat_handle)
                .expect("world sprite material");
            assert_eq!(mat.sampling.x, 0);
            assert_eq!(mat.sampling.w, 0);
        }
    }
}
