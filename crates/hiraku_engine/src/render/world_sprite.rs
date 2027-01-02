use crate::effect::post_process::EffectParameters;
use crate::effect::program::EffectInstance;
mod bindings;
use bevy::{
    asset::Handle,
    mesh::MeshVertexBufferLayoutRef,
    pbr::{Material, MaterialPipeline, MaterialPipelineKey, MaterialPlugin},
    prelude::*,
    reflect::TypePath,
    render::render_resource::{
        BlendComponent, BlendFactor, BlendOperation, BlendState, RenderPipelineDescriptor,
        ShaderType, SpecializedMeshPipelineError,
    },
    shader::ShaderRef,
};
use serde::{Deserialize, Serialize};

/// Hardware blend mode for 2D/3D world sprites and scene pictures.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PictureBlendMode {
    #[default]
    Normal,
    Add,
    Multiply,
    Screen,
    Subtract,
}

impl PictureBlendMode {
    pub(crate) const fn shader_code(self) -> u32 {
        match self {
            Self::Normal => 0,
            Self::Add => 1,
            Self::Multiply => 2,
            Self::Screen => 3,
            Self::Subtract => 4,
        }
    }

    pub(crate) const fn blend_state(self) -> Option<BlendState> {
        let keep_dst_alpha = BlendComponent {
            src_factor: BlendFactor::Zero,
            dst_factor: BlendFactor::One,
            operation: BlendOperation::Add,
        };
        match self {
            Self::Normal => None,
            Self::Add => Some(BlendState {
                color: BlendComponent {
                    src_factor: BlendFactor::SrcAlpha,
                    dst_factor: BlendFactor::One,
                    operation: BlendOperation::Add,
                },
                alpha: keep_dst_alpha,
            }),
            Self::Multiply => Some(BlendState {
                color: BlendComponent {
                    src_factor: BlendFactor::Dst,
                    dst_factor: BlendFactor::Zero,
                    operation: BlendOperation::Add,
                },
                alpha: keep_dst_alpha,
            }),
            Self::Screen => Some(BlendState {
                color: BlendComponent {
                    src_factor: BlendFactor::OneMinusDst,
                    dst_factor: BlendFactor::One,
                    operation: BlendOperation::Add,
                },
                alpha: keep_dst_alpha,
            }),
            Self::Subtract => Some(BlendState {
                color: BlendComponent {
                    src_factor: BlendFactor::SrcAlpha,
                    dst_factor: BlendFactor::One,
                    operation: BlendOperation::ReverseSubtract,
                },
                alpha: keep_dst_alpha,
            }),
        }
    }
}

/// Authoring data for a flat image rendered by Hiraku's 3D world camera.
///
/// The component deliberately owns image-space concerns while `Transform`
/// remains available for story-level position, scale and animation.
#[derive(Component, Clone, Debug)]
pub struct WorldSprite {
    /// Canvas/world XY plane: keep dot(normal, position) <= distance.
    pub clip_plane: Option<Vec3>,
    /// Nine-slice borders in source pixels: left, top, right, bottom.
    pub slice: Option<[f32; 4]>,
    pub clip: Option<hiraku_sprite3d::ClipRect>,
    pub clip_mask: Option<Handle<Image>>,
    /// Standard-library effect settings, independent of camera effects.
    pub post_process: EffectParameters,
    /// Optional program using the same effect ABI as fullscreen layers.
    pub effect_shader: Option<EffectInstance>,
    /// Hardware compositing blend mode for this sprite.
    pub blend_mode: PictureBlendMode,
    /// Noise frame (zero disables), grid width, grid height.
    pub noise: Vec3,
    pub dissolve: Option<DissolveMask>,
    pub image: Option<Handle<Image>>,
    /// Source rectangle as `[left, top, width, height]` in pixels.
    pub rect: Option<[f32; 4]>,
    pub color: Color,
    pub custom_size: Option<Vec2>,
    /// Normalized image pivot, measured from the bottom-left corner.
    pub pivot: Vec2,
    resolved_size: Option<Vec2>,
    resolved_pivot: Vec2,
}

#[derive(Clone, Debug)]
pub struct DissolveMask {
    pub reversed: bool,
    pub canvas_size: Vec2,
    pub image: Handle<Image>,
    pub path: String,
    pub softness: f32,
}

impl WorldSprite {
    pub fn from_image(image: Handle<Image>) -> Self {
        Self {
            clip_plane: None,
            slice: None,
            clip: None,
            clip_mask: None,
            post_process: EffectParameters::default(),
            effect_shader: None,
            blend_mode: PictureBlendMode::Normal,
            noise: Vec3::ZERO,
            dissolve: None,
            image: Some(image),
            rect: None,
            color: Color::WHITE,
            custom_size: None,
            pivot: Vec2::splat(0.5),
            resolved_size: None,
            resolved_pivot: Vec2::splat(0.5),
        }
    }

    pub fn from_color(color: Color, size: Vec2) -> Self {
        Self {
            clip_plane: None,
            slice: None,
            clip: None,
            clip_mask: None,
            post_process: EffectParameters::default(),
            effect_shader: None,
            blend_mode: PictureBlendMode::Normal,
            noise: Vec3::ZERO,
            dissolve: None,
            image: None,
            rect: None,
            color,
            custom_size: Some(size),
            pivot: Vec2::splat(0.5),
            resolved_size: Some(size),
            resolved_pivot: Vec2::splat(0.5),
        }
    }

    pub fn with_rect(mut self, rect: Option<[f32; 4]>) -> Self {
        self.rect = rect;
        self.resolved_size = rect.map(|rect| Vec2::new(rect[2], rect[3]));
        self
    }
}

#[derive(Asset, TypePath, Debug, Clone)]
pub struct WorldSpriteMaterial {
    pub effect_shader: Option<EffectInstance>,
    pub blend_mode: PictureBlendMode,
    pub clip_mask: Option<Handle<Image>>,
    pub sampling: UVec4,
    pub clip_plane: Vec4,
    pub slice_borders: Vec4,
    pub slice_size: Vec4,
    pub clip_bounds: Vec4,
    pub clip_axes: Vec4,
    pub effects: Vec4,
    pub post_process: EffectParameters,
    pub dissolve_mask: Option<Handle<Image>>,
    pub dissolve: Vec4,
    pub image: Option<Handle<Image>>,
    pub tint: Vec4,
    pub rect: Vec4,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct WorldSpriteKey {
    shader: Option<Handle<bevy::shader::Shader>>,
    blend_mode: PictureBlendMode,
    srgb_blend: bool,
}

impl From<&WorldSpriteMaterial> for WorldSpriteKey {
    fn from(material: &WorldSpriteMaterial) -> Self {
        Self {
            shader: material
                .effect_shader
                .as_ref()
                .map(|effect| effect.shader.shader.clone()),
            blend_mode: material.blend_mode,
            srgb_blend: material.sampling.w != 0,
        }
    }
}

#[derive(Clone, Debug, ShaderType)]
pub struct WorldSpriteUniform {
    clip_plane: Vec4,
    slice_borders: Vec4,
    slice_size: Vec4,
    clip_bounds: Vec4,
    clip_axes: Vec4,
    effects: Vec4,
    dissolve: Vec4,
    tint: Vec4,
    rect: Vec4,
}

impl From<&WorldSpriteMaterial> for WorldSpriteUniform {
    fn from(material: &WorldSpriteMaterial) -> Self {
        Self {
            clip_plane: material.clip_plane,
            slice_borders: material.slice_borders,
            slice_size: material.slice_size,
            clip_bounds: material.clip_bounds,
            clip_axes: material.clip_axes,
            effects: material.effects,
            dissolve: material.dissolve,
            tint: material.tint,
            rect: material.rect,
        }
    }
}

impl Material for WorldSpriteMaterial {
    fn specialize(
        _pipeline: &MaterialPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _layout: &MeshVertexBufferLayoutRef,
        key: MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        // Mirroring a picture along one axis reverses the quad's winding.
        descriptor.primitive.cull_mode = None;
        if let Some(fragment) = &mut descriptor.fragment {
            fragment.shader_defs.push(bevy::shader::ShaderDefVal::Bool(
                "HIRAKU_MATERIAL".into(),
                true,
            ));
            fragment.shader_defs.push(bevy::shader::ShaderDefVal::Bool(
                "HIRAKU_SRGB_BLEND".into(),
                key.bind_group_data.srgb_blend,
            ));
            fragment.shader_defs.push(bevy::shader::ShaderDefVal::UInt(
                "EFFECT_BINDING_GROUP".into(),
                bevy::pbr::MATERIAL_BIND_GROUP_INDEX as u32,
            ));
            if let Some(shader) = key.bind_group_data.shader {
                fragment.shader = shader;
            }
            if let Some(blend) = key.bind_group_data.blend_mode.blend_state() {
                for target in fragment.targets.iter_mut().flatten() {
                    target.blend = Some(blend);
                }
            }
        }
        Ok(())
    }
    fn fragment_shader() -> ShaderRef {
        "embedded://hiraku_engine/effect/shaders/standard.wesl".into()
    }

    fn alpha_mode(&self) -> AlphaMode {
        AlphaMode::Blend
    }

    fn enable_shadows() -> bool {
        false
    }
}

pub fn world_sprite_render_components(
    sprite: &WorldSprite,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<WorldSpriteMaterial>,
) -> (Mesh3d, MeshMaterial3d<WorldSpriteMaterial>) {
    let size = sprite.resolved_size.unwrap_or(Vec2::ONE).max(Vec2::ONE);
    let mesh = meshes.add(Rectangle::new(size.x, size.y));
    let material = materials.add(material_from_sprite(sprite));
    (Mesh3d(mesh), MeshMaterial3d(material))
}

fn material_from_sprite(sprite: &WorldSprite) -> WorldSpriteMaterial {
    WorldSpriteMaterial {
        effect_shader: sprite.effect_shader.clone(),
        blend_mode: sprite.blend_mode,
        clip_mask: sprite.clip_mask.clone(),
        sampling: UVec4::new(0, sprite.blend_mode.shader_code(), 0, 0),
        clip_plane: sprite
            .clip_plane
            .map_or(Vec4::ZERO, |plane| plane.extend(1.0)),
        slice_borders: sprite.slice.map(Vec4::from_array).unwrap_or(Vec4::ZERO),
        slice_size: sprite.slice.map_or(Vec4::ZERO, |_| {
            sprite
                .resolved_size
                .unwrap_or(Vec2::ONE)
                .extend(1.0)
                .extend(0.0)
        }),
        clip_bounds: sprite
            .clip
            .map_or(Vec4::ZERO, |clip| clip.shader_parameters()[0]),
        clip_axes: sprite.clip.map_or(Vec4::ZERO, |clip| {
            let mut axes = clip.shader_parameters()[1];
            axes.w = if sprite.clip_mask.is_some() { 1.0 } else { 0.0 };
            axes
        }),
        effects: Vec4::new(0.0, sprite.noise.x, sprite.noise.y, sprite.noise.z),
        post_process: sprite.post_process,
        dissolve_mask: sprite.dissolve.as_ref().map(|mask| mask.image.clone()),
        dissolve: sprite.dissolve.as_ref().map_or(Vec4::ZERO, |mask| {
            Vec4::new(
                if mask.reversed { -1.0 } else { 1.0 },
                mask.softness,
                mask.canvas_size.x,
                mask.canvas_size.y,
            )
        }),
        image: sprite.image.clone(),
        tint: sprite.color.to_linear().to_f32_array().into(),
        rect: sprite.rect.map(Vec4::from_array).unwrap_or(Vec4::ZERO),
    }
}

/// Resolves natural image sizes lazily and mirrors authoring changes into GPU
/// assets. No transform is rewritten, so animation state stays independent.
pub(crate) fn sync_world_sprites(
    mut commands: Commands,
    canvas: crate::display::SceneCanvas,
    images: Res<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<WorldSpriteMaterial>>,
    mut sprites: Query<
        (
            Entity,
            &mut WorldSprite,
            Option<&mut Mesh3d>,
            Option<&MeshMaterial3d<WorldSpriteMaterial>>,
            Has<crate::scene::BackgroundLayer>,
        ),
        Without<crate::scene::character_composite::LogicalCharacterPart>,
    >,
) {
    let live_render_size = canvas.get().map(|c| c.render_size().as_vec2());
    for (entity, mut sprite, mesh, material_handle, background) in &mut sprites {
        // Keep active dissolve masks synchronized with the current physical
        // offscreen render target dimensions (covers curtains, pictures, etc.).
        if let Some(render_size) = live_render_size
            && sprite
                .dissolve
                .as_ref()
                .is_some_and(|mask| mask.canvas_size != render_size)
            && let Some(mask) = sprite.dissolve.as_mut()
        {
            mask.canvas_size = render_size;
        }
        let size = sprite.custom_size.or_else(|| {
            sprite
                .rect
                .map(|rect| Vec2::new(rect[2], rect[3]))
                .or_else(|| {
                    sprite
                        .image
                        .as_ref()
                        .and_then(|handle| images.get(handle))
                        .map(|image| image.size_f32())
                })
        });
        // Fit only the default natural size. Explicit sizing and the entity's
        // story transform remain independent. Resolving here also covers lazy
        // image loads, background transitions, and snapshot reconstruction.
        let size = size.map(|size| {
            if background && sprite.custom_size.is_none() {
                canvas
                    .get()
                    .map_or(size, |canvas| fit_background_size(size, canvas.size.as_vec2()))
            } else {
                size
            }
        });

        if let Some(size) = size
            && (sprite.resolved_size != Some(size)
                || sprite.resolved_pivot != sprite.pivot
                || mesh.is_none())
        {
            let quad = Rectangle::new(size.x.max(1.0), size.y.max(1.0))
                .mesh()
                .build()
                .translated_by(((Vec2::splat(0.5) - sprite.pivot) * size).extend(0.0));
            let mesh_handle = meshes.add(quad);
            if let Some(mut mesh) = mesh {
                mesh.0 = mesh_handle;
            } else {
                commands.entity(entity).try_insert(Mesh3d(mesh_handle));
            }
            sprite.resolved_size = Some(size);
            sprite.resolved_pivot = sprite.pivot;
        }

        if let Some(material_handle) = material_handle {
            if sprite.is_changed()
                && let Some(mut material) = materials.get_mut(&material_handle.0)
            {
                *material = material_from_sprite(&sprite);
            }
        } else {
            let material = materials.add(material_from_sprite(&sprite));
            commands.entity(entity).try_insert(MeshMaterial3d(material));
        }
    }
}

pub(crate) fn fit_background_size(source: Vec2, viewport: Vec2) -> Vec2 {
    if !source.is_finite()
        || source.min_element() <= 0.0
        || !viewport.is_finite()
        || viewport.min_element() <= 0.0
    {
        return Vec2::ONE;
    }
    source * (viewport / source).min_element()
}

#[cfg(test)]
mod tests {
    use super::{fit_background_size as fit_background, *};

    #[test]
    fn off_center_pivot_moves_geometry_not_the_entity_and_resolves_lazily() {
        let mut app = App::new();
        app.init_resource::<Assets<Image>>()
            .init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<WorldSpriteMaterial>>()
            .add_systems(Update, sync_world_sprites);
        let mut sprite = WorldSprite::from_image(Handle::default());
        sprite.pivot = Vec2::new(0.25, 0.75);
        let transform = Transform::from_xyz(10.0, 20.0, 1.0)
            .with_scale(Vec3::splat(2.0))
            .with_rotation(Quat::from_rotation_z(std::f32::consts::FRAC_PI_2));
        let entity = app.world_mut().spawn((sprite, transform)).id();
        app.update();
        assert!(app.world().get::<Mesh3d>(entity).is_none());
        app.world_mut()
            .get_mut::<WorldSprite>(entity)
            .expect("sprite")
            .custom_size = Some(Vec2::new(100.0, 200.0));
        app.update();
        let mesh = app.world().get::<Mesh3d>(entity).expect("resolved mesh");
        let meshes = app.world().resource::<Assets<Mesh>>();
        let bevy::mesh::VertexAttributeValues::Float32x3(vertices) = meshes
            .get(&mesh.0)
            .expect("quad")
            .attribute(Mesh::ATTRIBUTE_POSITION)
            .expect("positions")
        else {
            panic!("position format")
        };
        let center =
            vertices.iter().map(|p| Vec3::from_array(*p)).sum::<Vec3>() / vertices.len() as f32;
        assert_eq!(center, Vec3::new(25.0, -50.0, 0.0));
        assert_eq!(
            transform.transform_point(center),
            Vec3::new(110.0, 70.0, 1.0)
        );
        assert_eq!(
            *app.world().get::<Transform>(entity).expect("logical pivot"),
            transform
        );
        app.world_mut()
            .get_mut::<WorldSprite>(entity)
            .expect("sprite")
            .pivot = Vec2::splat(0.5);
        app.update();
        assert_eq!(
            app.world()
                .get::<WorldSprite>(entity)
                .expect("reset")
                .resolved_pivot,
            Vec2::splat(0.5)
        );
    }

    #[test]
    fn custom_program_selects_material_pipeline_but_parameter_changes_do_not() {
        let mut shaders = Assets::<bevy::shader::Shader>::default();
        let program = crate::EffectShader::from_wesl(&mut shaders, "// fixture");
        let mut sprite = WorldSprite::from_image(Handle::default());
        let ordinary = WorldSpriteKey::from(&material_from_sprite(&sprite));
        sprite.effect_shader = Some(program.instance(&Vec4::splat(2.0)).expect("uniform"));
        let custom = material_from_sprite(&sprite);
        let key = WorldSpriteKey::from(&custom);
        assert_ne!(key, ordinary);
        assert_eq!(key.shader, Some(program.shader.clone()));
        assert_eq!(custom.post_process, sprite.post_process);
        sprite
            .effect_shader
            .as_mut()
            .expect("mounted effect")
            .uniform = crate::EffectUniform::new(&Vec4::splat(9.0)).expect("uniform");
        assert_eq!(key, WorldSpriteKey::from(&material_from_sprite(&sprite)));
    }

    #[test]
    fn background_fit_contains_image_without_distortion() {
        let viewport = Vec2::new(1920.0, 1080.0);
        assert_eq!(
            fit_background(Vec2::new(3840.0, 2160.0), viewport),
            viewport
        );
        assert_eq!(
            fit_background(Vec2::new(4096.0, 2048.0), viewport),
            Vec2::new(1920.0, 960.0)
        );
        assert_eq!(
            fit_background(Vec2::new(100.0, 200.0), viewport),
            Vec2::new(540.0, 1080.0)
        );
    }

    #[test]
    fn background_fit_handles_invalid_dimensions() {
        assert_eq!(fit_background(Vec2::ZERO, Vec2::ONE), Vec2::ONE);
        assert_eq!(fit_background(Vec2::ONE, Vec2::splat(f32::NAN)), Vec2::ONE);
    }

    #[test]
    fn background_sync_preserves_story_transform_and_explicit_size() {
        let mut app = App::new();
        app.init_resource::<Assets<Image>>()
            .init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<WorldSpriteMaterial>>()
            .insert_resource(crate::HirakuCanvas::new(
                Handle::default(),
                UVec2::new(1920, 1080),
            ))
            .add_systems(Update, sync_world_sprites);
        let source =
            WorldSprite::from_image(Handle::default()).with_rect(Some([0.0, 0.0, 4096.0, 2048.0]));
        let transform = Transform::from_xyz(12.0, 34.0, -10.0).with_scale(Vec3::splat(2.0));
        let background = app
            .world_mut()
            .spawn((
                source.clone(),
                crate::scene::BackgroundLayer {
                    path: "background/room".into(),
                },
                transform,
            ))
            .id();
        let actor = app.world_mut().spawn(source.clone()).id();
        let mut sized = source;
        sized.custom_size = Some(Vec2::new(320.0, 180.0));
        let explicit = app
            .world_mut()
            .spawn((
                sized,
                crate::scene::BackgroundLayer {
                    path: "background/detail".into(),
                },
            ))
            .id();
        app.update();
        assert_eq!(
            app.world()
                .get::<WorldSprite>(background)
                .expect("background")
                .resolved_size,
            Some(Vec2::new(1920.0, 960.0))
        );
        assert_eq!(
            *app.world()
                .get::<Transform>(background)
                .expect("story transform"),
            transform
        );
        assert_eq!(
            app.world()
                .get::<WorldSprite>(actor)
                .expect("actor")
                .resolved_size,
            Some(Vec2::new(4096.0, 2048.0))
        );
        assert_eq!(
            app.world()
                .get::<WorldSprite>(explicit)
                .expect("explicit size")
                .resolved_size,
            Some(Vec2::new(320.0, 180.0))
        );
        app.world_mut().resource_mut::<crate::HirakuCanvas>().size = UVec2::new(960, 540);
        app.update();
        assert_eq!(
            app.world()
                .get::<WorldSprite>(background)
                .expect("resized background")
                .resolved_size,
            Some(Vec2::new(960.0, 480.0))
        );
    }

    #[test]
    fn active_curtain_dissolve_refreshes_physical_canvas_size_when_render_scale_changes() {
        let mut app = App::new();
        app.init_resource::<Assets<Image>>()
            .init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<WorldSpriteMaterial>>()
            .insert_resource(crate::HirakuCanvas::with_render_scale(
                Handle::default(),
                UVec2::new(1280, 720),
                1.0,
            ))
            .add_systems(Update, sync_world_sprites);
        let mut curtain = WorldSprite::from_color(Color::BLACK, Vec2::new(1280.0, 720.0));
        curtain.dissolve = Some(DissolveMask {
            path: "rules/fade.png".into(),
            image: Handle::default(),
            softness: 0.25,
            canvas_size: Vec2::new(1280.0, 720.0),
            reversed: false,
        });
        let entity = app.world_mut().spawn(curtain).id();
        app.update();

        // Dynamically switch render scale 1x -> 2x mid-dissolve.
        *app.world_mut().resource_mut::<crate::HirakuCanvas>() =
            crate::HirakuCanvas::with_render_scale(Handle::default(), UVec2::new(1280, 720), 2.0);
        app.update();

        let sprite = app.world().get::<WorldSprite>(entity).unwrap();
        assert_eq!(
            sprite.dissolve.as_ref().unwrap().canvas_size,
            Vec2::new(2560.0, 1440.0)
        );
        let mat_handle = app
            .world()
            .get::<MeshMaterial3d<WorldSpriteMaterial>>(entity)
            .unwrap();
        let mat = app
            .world()
            .resource::<Assets<WorldSpriteMaterial>>()
            .get(&mat_handle.0)
            .unwrap();
        assert_eq!(mat.dissolve.z, 2560.0);
        assert_eq!(mat.dissolve.w, 1440.0);
    }
}

pub fn install(app: &mut App) {
    app.add_plugins(MaterialPlugin::<WorldSpriteMaterial>::default())
        // Story systems mutate authoring state in `Update`; mirror it once
        // before bounds & visibility culling so newly spawned sprites enter
        // `VisibleEntities` on their very first frame without a 1-frame gap.
        .add_systems(
            PostUpdate,
            sync_world_sprites.before(bevy::camera::visibility::VisibilitySystems::CalculateBounds),
        );
}
