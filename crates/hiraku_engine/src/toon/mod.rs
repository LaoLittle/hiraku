//! Built-in generic Cel/Toon shading for 3D glTF actors and 3D stages.
//!
//! Attach [`ToonSurfaceRoot`] to any scene root entity (such as a glTF actor's
//! scene holder, a 3D `StageRoot`, or an editor preview root). [`HirakuToonPlugin`]
//! converts descendant `StandardMaterial` meshes to [`HirakuToonMaterial`], tracks
//! optional head-ellipsoid face anchors, and spawns/syncs inverted-hull
//! [`HirakuToonOutlineMaterial`] companion entities that mirror skinning, morph
//! targets, transforms, visibility, and [`RenderLayers`].

mod config;
mod material;

pub use config::{GltfShadingConfig, ToonConfig, ToonMaterialOverride};
pub use material::{HirakuToonMaterial, HirakuToonOutlineMaterial, ToonExtension};

use bevy::{
    asset::{AssetEvent, AssetId, embedded_asset},
    camera::{
        primitives::Aabb,
        visibility::{DynamicSkinnedMeshBounds, NoFrustumCulling, RenderLayers},
    },
    gltf::GltfMaterialName,
    light::{NotShadowCaster, NotShadowReceiver},
    mesh::{morph::MeshMorphWeights, skinning::SkinnedMesh},
    pbr::MaterialPlugin,
    platform::collections::HashMap,
    prelude::*,
    transform::TransformSystems,
};

use material::{
    ProfileKey, ResolvedToonProfile, build_outline_material, toon_base_material,
};

/// Default head center offset above the anchor bone (metres, scaled by root scale)
/// when [`ToonConfig::face_center`] is not explicitly set.
const DEFAULT_HEAD_CENTER_HEIGHT: f32 = 0.075;

/// Opts an entity and all of its descendants (including late-loaded glTF scenes)
/// into built-in cel/toon shading and optional inverted-hull outlines.
#[derive(Component, Clone, Debug, Default, PartialEq)]
pub struct ToonSurfaceRoot(pub ToonConfig);

impl ToonSurfaceRoot {
    pub fn new(config: ToonConfig) -> Self {
        Self(config)
    }
}

/// Marker on spawned inverted-hull outline companion entities.
#[derive(Component, Debug, Clone, Copy, Default)]
pub struct HirakuToonOutline;

/// Points an outline companion entity back to its source mesh entity.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct HirakuToonCompanionOf(pub Entity);

/// System sets for [`HirakuToonPlugin`] in [`PostUpdate`].
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToonSystems {
    Convert,
    Companions,
    FaceAnchors,
}

/// Registers embedded cel/toon shaders, material plugins, and automatic surface
/// conversion / outline companion / face-anchor sync systems.
pub struct HirakuToonPlugin;

impl Plugin for HirakuToonPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "shaders/toon.wesl");
        embedded_asset!(app, "shaders/toon_outline.wesl");
        app.init_resource::<ToonCache>()
            .add_plugins((
                MaterialPlugin::<HirakuToonMaterial>::default(),
                MaterialPlugin::<HirakuToonOutlineMaterial>::default(),
            ))
            .add_systems(
                PostUpdate,
                (
                    refresh_sources,
                    convert_toon_surfaces.in_set(ToonSystems::Convert),
                    spawn_outline_companions.in_set(ToonSystems::Companions),
                    sync_outline_companions.in_set(ToonSystems::Companions),
                )
                    .chain()
                    .before(TransformSystems::Propagate),
            )
            .add_systems(
                PostUpdate,
                update_face_anchors
                    .in_set(ToonSystems::FaceAnchors)
                    .after(TransformSystems::Propagate),
            );
    }
}

// ---------------------------------------------------------------------------
// Cache and internal bookkeeping

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ToonKey {
    source: AssetId<StandardMaterial>,
    profile: ProfileKey,
    /// Face-tracked materials carry per-root head uniforms, so they are keyed per root.
    face_root: Option<Entity>,
}

struct FaceAnchorState {
    root: Entity,
    joint_name: String,
    joint: Option<Entity>,
    forward: Vec3,
    up: Vec3,
    center: Option<Vec3>,
    blend: f32,
}

struct CachedToon {
    toon: Handle<HirakuToonMaterial>,
    outline: Option<Handle<HirakuToonOutlineMaterial>>,
    profile: ResolvedToonProfile,
    face: Option<FaceAnchorState>,
}

#[derive(Resource, Default)]
struct ToonCache(HashMap<ToonKey, CachedToon>);

/// Attached to converted mesh entities. Retains the original strong
/// `Handle<StandardMaterial>` so Bevy only emits `AssetEvent::Unused` when no
/// entity references it anymore.
#[derive(Component)]
struct ToonSource {
    material: Handle<StandardMaterial>,
    key: ToonKey,
    root: Entity,
    wants_outline: bool,
}

#[derive(Component)]
struct ToonOutlineLink(Entity);

pub(crate) fn clear_world(world: &mut World) {
    let companions: Vec<Entity> = world
        .query::<&ToonOutlineLink>()
        .iter(world)
        .map(|link| link.0)
        .collect();
    for entity in companions {
        if let Ok(entity_mut) = world.get_entity_mut(entity) {
            entity_mut.despawn();
        }
    }
    if let Some(mut cache) = world.get_resource_mut::<ToonCache>() {
        cache.0.clear();
    }
}

fn find_toon_root<'a>(
    entity: Entity,
    roots: &'a Query<&ToonSurfaceRoot>,
    parents: &Query<&ChildOf>,
) -> Option<(Entity, &'a ToonConfig)> {
    let mut current = entity;
    loop {
        if let Ok(root) = roots.get(current) {
            return Some((current, &root.0));
        }
        current = parents.get(current).ok()?.parent();
    }
}

fn is_descendant(entity: Entity, root: Entity, parents: &Query<&ChildOf>) -> bool {
    let mut current = entity;
    loop {
        if current == root {
            return true;
        }
        match parents.get(current) {
            Ok(parent) => current = parent.parent(),
            Err(_) => return false,
        }
    }
}

// ---------------------------------------------------------------------------
// Systems

fn refresh_sources(
    mut events: MessageReader<AssetEvent<StandardMaterial>>,
    sources: Res<Assets<StandardMaterial>>,
    mut cache: ResMut<ToonCache>,
    mut materials: ResMut<Assets<HirakuToonMaterial>>,
    mut outlines: ResMut<Assets<HirakuToonOutlineMaterial>>,
) {
    for event in events.read() {
        match event {
            AssetEvent::Modified { id } => {
                let Some(source) = sources.get(*id) else {
                    continue;
                };
                for (key, cached) in &cache.0 {
                    if key.source != *id {
                        continue;
                    }
                    if let Some(mut mat) = materials.get_mut(&cached.toon) {
                        mat.base = toon_base_material(source);
                    }
                    if let Some(handle) = &cached.outline
                        && let Some(rebuilt) = build_outline_material(source, &cached.profile)
                        && let Some(mut mat) = outlines.get_mut(handle)
                    {
                        *mat = rebuilt;
                    }
                }
            }
            AssetEvent::Unused { id } | AssetEvent::Removed { id } => {
                cache.0.retain(|key, cached| {
                    if key.source != *id {
                        return true;
                    }
                    materials.remove(cached.toon.id());
                    if let Some(outline) = &cached.outline {
                        outlines.remove(outline.id());
                    }
                    false
                });
            }
            _ => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn convert_toon_surfaces(
    mut commands: Commands,
    mut redraw: crate::stage::redraw::StageRedraw,
    roots: Query<&ToonSurfaceRoot>,
    parents: Query<&ChildOf>,
    standard: Query<
        (
            Entity,
            &MeshMaterial3d<StandardMaterial>,
            Option<&GltfMaterialName>,
            Option<&Name>,
        ),
        Without<HirakuToonCompanionOf>,
    >,
    converted: Query<
        (
            Entity,
            &ToonSource,
            Option<&GltfMaterialName>,
            Option<&Name>,
        ),
        Without<HirakuToonCompanionOf>,
    >,
    sources: Res<Assets<StandardMaterial>>,
    mut materials: ResMut<Assets<HirakuToonMaterial>>,
    mut outline_materials: ResMut<Assets<HirakuToonOutlineMaterial>>,
    mut cache: ResMut<ToonCache>,
) {
    let mut changed = false;

    // 1. Revert meshes that left their ToonSurfaceRoot, or re-convert when ToonConfig changed live.
    for (entity, toon_source, mat_name, node_name) in &converted {
        let Some((root, config)) = find_toon_root(entity, &roots, &parents) else {
            commands
                .entity(entity)
                .remove::<(
                    MeshMaterial3d<HirakuToonMaterial>,
                    ToonSource,
                    ToonOutlineLink,
                )>()
                .insert(MeshMaterial3d(toon_source.material.clone()));
            changed = true;
            continue;
        };

        let ov = config.match_override(
            mat_name.map(|m| m.0.as_str()),
            node_name.map(Name::as_str),
        );
        let profile = ResolvedToonProfile::from_config(config, ov);
        let next_key = ToonKey {
            source: toon_source.material.id(),
            profile: profile.key(),
            face_root: profile.is_face_tracked().then_some(root),
        };
        if next_key != toon_source.key || root != toon_source.root {
            let Some(source_mat) = sources.get(&toon_source.material) else {
                continue;
            };
            let (toon_handle, wants_outline) = get_or_insert_cached(
                &mut cache,
                next_key.clone(),
                root,
                source_mat,
                profile,
                &mut materials,
                &mut outline_materials,
            );
            commands
                .entity(entity)
                .remove::<ToonOutlineLink>()
                .insert((
                    MeshMaterial3d(toon_handle),
                    ToonSource {
                        material: toon_source.material.clone(),
                        key: next_key,
                        root,
                        wants_outline,
                    },
                ));
            changed = true;
        }
    }

    // 2. Convert newly discovered StandardMaterial meshes under any ToonSurfaceRoot.
    for (entity, mat_handle, mat_name, node_name) in &standard {
        let Some((root, config)) = find_toon_root(entity, &roots, &parents) else {
            continue;
        };
        let Some(source_mat) = sources.get(&mat_handle.0) else {
            continue;
        };
        let ov = config.match_override(
            mat_name.map(|m| m.0.as_str()),
            node_name.map(Name::as_str),
        );
        let profile = ResolvedToonProfile::from_config(config, ov);
        let key = ToonKey {
            source: mat_handle.0.id(),
            profile: profile.key(),
            face_root: profile.is_face_tracked().then_some(root),
        };
        let (toon_handle, wants_outline) = get_or_insert_cached(
            &mut cache,
            key.clone(),
            root,
            source_mat,
            profile,
            &mut materials,
            &mut outline_materials,
        );
        commands
            .entity(entity)
            .remove::<MeshMaterial3d<StandardMaterial>>()
            .insert((
                MeshMaterial3d(toon_handle),
                ToonSource {
                    material: mat_handle.0.clone(),
                    key,
                    root,
                    wants_outline,
                },
            ));
        changed = true;
    }

    if changed {
        redraw.request();
    }
}

fn get_or_insert_cached(
    cache: &mut ToonCache,
    key: ToonKey,
    root: Entity,
    source_mat: &StandardMaterial,
    profile: ResolvedToonProfile,
    materials: &mut Assets<HirakuToonMaterial>,
    outline_materials: &mut Assets<HirakuToonOutlineMaterial>,
) -> (Handle<HirakuToonMaterial>, bool) {
    let cached = cache.0.entry(key).or_insert_with(|| {
        let face = profile.is_face_tracked().then(|| FaceAnchorState {
            root,
            joint_name: profile
                .face_anchor
                .clone()
                .unwrap_or_else(|| "Head".to_owned()),
            joint: None,
            forward: profile.face_forward,
            up: profile.face_up,
            center: profile.face_center,
            blend: profile.face_normal_blend,
        });
        let toon = materials.add(HirakuToonMaterial {
            base: toon_base_material(source_mat),
            extension: ToonExtension {
                params: profile.uniform(),
            },
        });
        let outline = build_outline_material(source_mat, &profile)
            .map(|outline| outline_materials.add(outline));
        CachedToon {
            toon,
            outline,
            profile,
            face,
        }
    });
    (cached.toon.clone(), cached.outline.is_some())
}

#[allow(clippy::type_complexity)]
fn spawn_outline_companions(
    mut commands: Commands,
    mut redraw: crate::stage::redraw::StageRedraw,
    cache: Res<ToonCache>,
    sources: Query<
        (
            Entity,
            &ToonSource,
            (
                &Mesh3d,
                &Transform,
                Option<&ChildOf>,
                Option<&SkinnedMesh>,
                Option<&MeshMorphWeights>,
                Option<&Visibility>,
            ),
            (
                Option<&Aabb>,
                Has<DynamicSkinnedMeshBounds>,
                Has<NoFrustumCulling>,
                Option<&RenderLayers>,
            ),
        ),
        (Without<ToonOutlineLink>, Without<HirakuToonCompanionOf>),
    >,
) {
    let mut spawned = false;
    for (
        entity,
        source,
        (mesh, transform, parent, skin, morph, visibility),
        (aabb, dynamic_bounds, no_culling, layers),
    ) in &sources
    {
        if !source.wants_outline {
            continue;
        }
        let Some(cached) = cache.0.get(&source.key) else {
            continue;
        };
        let Some(material) = cached.outline.clone() else {
            continue;
        };
        let mut companion = commands.spawn((
            HirakuToonOutline,
            HirakuToonCompanionOf(entity),
            mesh.clone(),
            MeshMaterial3d(material),
            *transform,
            visibility.copied().unwrap_or_default(),
            NotShadowCaster,
            NotShadowReceiver,
        ));
        if let Some(parent) = parent {
            companion.insert(ChildOf(parent.parent()));
        }
        if let Some(skin) = skin {
            companion.insert(skin.clone());
        }
        if let Some(morph) = morph {
            companion.insert(morph.clone());
        }
        if let Some(aabb) = aabb {
            companion.insert(*aabb);
        }
        if dynamic_bounds {
            companion.insert(DynamicSkinnedMeshBounds);
        }
        if no_culling {
            companion.insert(NoFrustumCulling);
        }
        if let Some(layers) = layers {
            companion.insert(layers.clone());
        }
        let outline_entity = companion.id();
        commands
            .entity(entity)
            .insert(ToonOutlineLink(outline_entity));
        spawned = true;
    }
    if spawned {
        redraw.request();
    }
}

#[allow(clippy::type_complexity)]
fn sync_outline_companions(
    mut commands: Commands,
    mut redraw: crate::stage::redraw::StageRedraw,
    mut companions: Query<
        (
            Entity,
            &HirakuToonCompanionOf,
            &mut Transform,
            &mut Visibility,
            &Mesh3d,
            Option<&RenderLayers>,
            Option<&mut MeshMorphWeights>,
        ),
        With<HirakuToonOutline>,
    >,
    sources: Query<
        (
            Option<&ToonOutlineLink>,
            Ref<Transform>,
            Option<&Visibility>,
            &Mesh3d,
            Option<&RenderLayers>,
            Option<Ref<MeshMorphWeights>>,
        ),
        (With<ToonSource>, Without<HirakuToonCompanionOf>),
    >,
) {
    let mut synced = false;
    for (entity, of, mut transform, mut visibility, mesh, layers, companion_morph) in &mut companions
    {
        let linked = sources
            .get(of.0)
            .ok()
            .filter(|(link, ..)| link.map(|l| l.0) == Some(entity));
        let Some((
            _,
            source_transform,
            source_visibility,
            source_mesh,
            source_layers,
            source_morph,
        )) = linked
        else {
            commands.entity(entity).try_despawn();
            synced = true;
            continue;
        };

        if source_transform.is_changed() && *transform != *source_transform {
            *transform = *source_transform;
            synced = true;
        }
        let desired_vis = source_visibility.copied().unwrap_or_default();
        if *visibility != desired_vis {
            *visibility = desired_vis;
            synced = true;
        }
        if mesh != source_mesh {
            commands.entity(entity).try_insert(source_mesh.clone());
            synced = true;
        }
        if let Some(source_morph) = source_morph
            && source_morph.is_changed()
        {
            match companion_morph {
                Some(mut own_morph) => {
                    *own_morph = (*source_morph).clone();
                }
                None => {
                    commands.entity(entity).try_insert((*source_morph).clone());
                }
            }
        }
        match (source_layers, layers) {
            (Some(src), Some(own)) if src == own => {}
            (Some(src), _) => {
                commands.entity(entity).try_insert(src.clone());
                synced = true;
            }
            (None, Some(_)) => {
                commands.entity(entity).try_remove::<RenderLayers>();
                synced = true;
            }
            (None, None) => {}
        }
    }
    if synced {
        redraw.request();
    }
}

fn update_face_anchors(
    mut cache: ResMut<ToonCache>,
    roots: Query<Option<&GlobalTransform>, With<ToonSurfaceRoot>>,
    names: Query<(Entity, &Name)>,
    parents: Query<&ChildOf>,
    globals: Query<&GlobalTransform>,
    mut materials: ResMut<Assets<HirakuToonMaterial>>,
    mut outlines: ResMut<Assets<HirakuToonOutlineMaterial>>,
) {
    // Drop per-root cached face materials once their ToonSurfaceRoot is gone.
    cache.0.retain(|_, cached| {
        let alive = cached
            .face
            .as_ref()
            .is_none_or(|face| roots.contains(face.root));
        if !alive {
            materials.remove(cached.toon.id());
            if let Some(outline) = &cached.outline {
                outlines.remove(outline.id());
            }
        }
        alive
    });

    for cached in cache.0.values_mut() {
        let Some(face) = cached.face.as_mut() else {
            continue;
        };
        let Ok(root_transform) = roots.get(face.root) else {
            continue;
        };
        if face.joint.is_none_or(|joint| !globals.contains(joint)) {
            face.joint = names
                .iter()
                .find(|(entity, name)| {
                    name.as_str() == face.joint_name
                        && is_descendant(*entity, face.root, &parents)
                })
                .map(|(entity, _)| entity);
        }
        let (center, forward, up, blend) = match face.joint.and_then(|j| globals.get(j).ok()) {
            Some(joint) => {
                let affine = joint.affine();
                let forward = affine
                    .transform_vector3(face.forward)
                    .try_normalize()
                    .unwrap_or(Vec3::Z);
                let up_raw = affine.transform_vector3(face.up);
                let up = (up_raw - forward * up_raw.dot(forward))
                    .try_normalize()
                    .unwrap_or_else(|| forward.any_orthonormal_vector());
                let center = match face.center {
                    Some(local) => affine.transform_point3(local),
                    None => {
                        let scale = root_transform.map_or(1.0, |root| {
                            root.to_scale_rotation_translation().0.max_element()
                        });
                        joint.translation() + up * DEFAULT_HEAD_CENTER_HEIGHT * scale
                    }
                };
                (center, forward, up, face.blend)
            }
            None => (Vec3::ZERO, Vec3::Z, Vec3::Y, 0.0),
        };
        let head_center = center.extend(blend);
        let head_forward = forward.extend(0.0);
        let head_up = up.extend(0.0);
        let unchanged = materials.get(&cached.toon).is_none_or(|mat| {
            let p = &mat.extension.params;
            p.head_center == head_center
                && p.head_forward == head_forward
                && p.head_up == head_up
        });
        if !unchanged
            && let Some(mut mat) = materials.get_mut(&cached.toon)
        {
            let p = &mut mat.extension.params;
            p.head_center = head_center;
            p.head_forward = head_forward;
            p.head_up = head_up;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::shader::{ShaderCache, ShaderCacheSource, ShaderDefVal};

    fn test_app() -> App {
        let mut app = App::new();
        app.init_resource::<Assets<StandardMaterial>>()
            .init_resource::<Assets<HirakuToonMaterial>>()
            .init_resource::<Assets<HirakuToonOutlineMaterial>>()
            .init_resource::<ToonCache>()
            .add_systems(
                Update,
                (
                    convert_toon_surfaces,
                    spawn_outline_companions,
                    sync_outline_companions,
                    update_face_anchors,
                )
                    .chain(),
            );
        app
    }

    #[test]
    fn toon_wesl_links_and_validates_with_naga() {
        let modules = [
            (
                "bevy_pbr/render/forward_io",
                "struct VertexOutput { @builtin(position) position: vec4<f32>, @location(0) world_position: vec4<f32>, @location(1) world_normal: vec3<f32>, @location(2) uv: vec2<f32> }; struct FragmentOutput { @location(0) color: vec4<f32> };",
            ),
            (
                "bevy_pbr/render/pbr_types",
                "const STANDARD_MATERIAL_FLAGS_UNLIT_BIT: u32 = 1u; struct Material { flags: u32, alpha_cutoff: f32, base_color: vec4<f32>, emissive: vec4<f32> }; struct PbrInput { material: Material, N: vec3<f32>, V: vec3<f32>, world_normal: vec3<f32>, world_position: vec4<f32>, frag_coord: vec4<f32>, flags: u32, directional_shadow_factor: f32, diffuse_occlusion: vec3<f32> };",
            ),
            (
                "bevy_pbr/render/pbr_fragment",
                "import package::render::{forward_io::VertexOutput, pbr_types::{PbrInput, Material}}; fn pbr_input_from_standard_material(v: VertexOutput, front: bool) -> PbrInput { return PbrInput(Material(0u, 0.5, vec4<f32>(0.8, 0.7, 0.6, 1.0), vec4<f32>(0.0)), vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(0.0, 0.0, 1.0), vec3<f32>(0.0, 1.0, 0.0), v.world_position, v.position, 0u, 1.0, vec3<f32>(1.0)); }",
            ),
            (
                "bevy_pbr/render/pbr_functions",
                "import package::render::pbr_types::PbrInput; fn alpha_discard(flags: u32, cutoff: f32, color: vec4<f32>) -> vec4<f32> { return color; } fn main_pass_post_lighting_processing(p: PbrInput, color: vec4<f32>) -> vec4<f32> { return color; }",
            ),
            (
                "bevy_pbr/render/mesh_view_types",
                "const DIRECTIONAL_LIGHT_FLAGS_SHADOWS_ENABLED_BIT: u32 = 1u; struct DirectionalLight { direction_to_light: vec3<f32>, color: vec4<f32>, flags: u32 }; struct Lights { directional_lights: array<DirectionalLight, 10u>, n_directional_lights: u32, ambient_color: vec4<f32> };",
            ),
            (
                "bevy_pbr/render/mesh_view_bindings",
                "import package::render::mesh_view_types::Lights; struct View { exposure: f32, view_from_world: mat4x4<f32> }; @group(0) @binding(0) var<uniform> view: View; @group(0) @binding(1) var<uniform> lights: Lights;",
            ),
            (
                "bevy_pbr/render/mesh_types",
                "const MESH_FLAGS_SHADOW_RECEIVER_BIT: u32 = 1u;",
            ),
            (
                "bevy_pbr/render/shadows",
                "fn fetch_directional_shadow(light_id: u32, frag_position: vec4<f32>, surface_normal: vec3<f32>, view_z: f32, frag_coord: vec2<f32>) -> f32 { return 1.0; }",
            ),
            (
                "hiraku_engine/toon/shaders/toon",
                include_str!("shaders/toon.wesl"),
            ),
        ];

        let mut cache = ShaderCache::new((), |_, source, _| {
            let ShaderCacheSource::Wgsl(source) = source else {
                panic!("WGSL expected");
            };
            let module = naga::front::wgsl::parse_str(&source)
                .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&source)));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&source)));
            Ok(source)
        });
        for (i, (name, source)) in modules.iter().enumerate() {
            cache.set_shader(
                AssetId::Uuid {
                    uuid: uuid::Uuid::from_u128(i as u128 + 1),
                },
                Shader::from_wesl(*source, format!("embedded://{name}.wesl")),
            );
        }
        cache
            .get(
                0,
                AssetId::Uuid {
                    uuid: uuid::Uuid::from_u128(modules.len() as u128),
                },
                &[ShaderDefVal::UInt("MATERIAL_BIND_GROUP".into(), 3)],
            )
            .expect("toon.wesl links and validates");
    }

    #[test]
    fn toon_outline_wesl_links_and_validates_all_feature_variants_with_naga() {
        let modules = [
            (
                "bevy_pbr/render/mesh_bindings",
                "struct Mesh { first_vertex_index: u32, morph_descriptor_index: u32 }; @group(1) @binding(0) var<storage> mesh: array<Mesh>;",
            ),
            (
                "bevy_pbr/render/mesh_functions",
                "fn get_world_from_local(instance_index: u32) -> mat4x4<f32> { return mat4x4<f32>(); } fn mesh_normal_local_to_world(normal: vec3<f32>, instance_index: u32) -> vec3<f32> { return normal; } fn mesh_position_local_to_world(world_from_local: mat4x4<f32>, pos: vec4<f32>) -> vec4<f32> { return world_from_local * pos; }",
            ),
            (
                "bevy_pbr/render/skinning",
                "fn skin_model(indices: vec4<u32>, weights: vec4<f32>, instance_index: u32) -> mat4x4<f32> { return mat4x4<f32>(); } fn skin_normals(world_from_local: mat4x4<f32>, normal: vec3<f32>) -> vec3<f32> { return normal; }",
            ),
            (
                "bevy_pbr/render/morph",
                "fn layer_count(desc: u32) -> u32 { return 1u; } fn weight_at(i: u32, desc: u32) -> f32 { return 0.0; } fn morph_position(v: u32, i: u32, desc: u32) -> vec3<f32> { return vec3<f32>(0.0); } fn morph_normal(v: u32, i: u32, desc: u32) -> vec3<f32> { return vec3<f32>(0.0); }",
            ),
            (
                "bevy_pbr/render/forward_io",
                "struct Vertex { @builtin(instance_index) instance_index: u32, @location(0) position: vec3<f32> }; struct UncompressedVertex { index: u32, position: vec3<f32>, normal: vec3<f32>, uv: vec2<f32>, joint_indices: vec4<u32>, joint_weights: vec4<f32> }; fn decompress_vertex(v: Vertex, instance_index: u32) -> UncompressedVertex { return UncompressedVertex(0u, v.position, vec3<f32>(0.0, 1.0, 0.0), vec2<f32>(0.0), vec4<u32>(0u), vec4<f32>(1.0, 0.0, 0.0, 0.0)); }",
            ),
            (
                "bevy_pbr/render/mesh_view_bindings",
                "struct DirectionalLight { direction_to_light: vec3<f32>, flags: u32, color: vec4<f32> }; struct Lights { directional_lights: array<DirectionalLight, 10u>, ambient_color: vec4<f32>, n_directional_lights: u32 }; struct ColorGrading { exposure: f32, _pad0: f32, _pad1: f32, _pad2: f32 }; struct View { clip_from_world: mat4x4<f32>, viewport: vec4<f32>, color_grading: ColorGrading, mip_bias: f32, exposure: f32 }; @group(0) @binding(0) var<uniform> view: View; @group(0) @binding(1) var<uniform> lights: Lights;",
            ),
            (
                "bevy_core_pipeline/tonemapping",
                "import bevy_pbr::render::mesh_view_bindings::ColorGrading; fn tone_mapping(color: vec4<f32>, grading: ColorGrading) -> vec4<f32> { return color; }",
            ),
            (
                "hiraku_engine/toon/shaders/toon_outline",
                include_str!("shaders/toon_outline.wesl"),
            ),
        ];

        let mut cache = ShaderCache::new((), |_, source, _| {
            let ShaderCacheSource::Wgsl(source) = source else {
                panic!("WGSL expected");
            };
            let module = naga::front::wgsl::parse_str(&source)
                .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&source)));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&source)));
            Ok(source)
        });
        for (i, (name, source)) in modules.iter().enumerate() {
            cache.set_shader(
                AssetId::Uuid {
                    uuid: uuid::Uuid::from_u128(i as u128 + 1),
                },
                Shader::from_wesl(*source, format!("embedded://{name}.wesl")),
            );
        }
        let target_id = AssetId::Uuid {
            uuid: uuid::Uuid::from_u128(modules.len() as u128),
        };
        let variants = [
            (false, false, false, false, false),
            (true, true, true, true, true),
            (true, false, true, true, false),
            (false, true, true, false, true),
        ];
        for (idx, (skinned, morphs, normals, uvs, tonemap)) in variants.into_iter().enumerate() {
            let mut defs = vec![ShaderDefVal::UInt("MATERIAL_BIND_GROUP".into(), 3)];
            if skinned {
                defs.push(ShaderDefVal::Bool("SKINNED".into(), true));
            }
            if morphs {
                defs.push(ShaderDefVal::Bool("MORPH_TARGETS".into(), true));
            }
            if normals {
                defs.push(ShaderDefVal::Bool("VERTEX_NORMALS".into(), true));
            }
            if uvs {
                defs.push(ShaderDefVal::Bool("VERTEX_UVS_A".into(), true));
            }
            if tonemap {
                defs.push(ShaderDefVal::Bool("TONEMAP_IN_SHADER".into(), true));
            }
            cache
                .get(idx, target_id, &defs)
                .unwrap_or_else(|err| panic!("toon_outline variant {idx} failed: {err}"));
        }
    }

    #[test]
    fn converts_opaque_and_blend_skips_blend_outline_and_syncs_layers_and_visibility() {
        let mut app = test_app();
        let opaque = app
            .world_mut()
            .resource_mut::<Assets<StandardMaterial>>()
            .add(StandardMaterial {
                base_color: Color::srgb(0.9, 0.85, 0.8),
                alpha_mode: AlphaMode::Opaque,
                ..default()
            });
        let blend = app
            .world_mut()
            .resource_mut::<Assets<StandardMaterial>>()
            .add(StandardMaterial {
                base_color: Color::srgba(1.0, 0.8, 0.8, 0.5),
                alpha_mode: AlphaMode::Blend,
                ..default()
            });

        let mut cfg = ToonConfig::default();
        cfg.face_anchor = Some("Head".into());
        cfg.materials.insert(
            "face".into(),
            ToonMaterialOverride {
                is_face: Some(true),
                shading_weight: Some(0.6),
                ..default()
            },
        );

        let root = app
            .world_mut()
            .spawn((
                ToonSurfaceRoot(cfg),
                Transform::default(),
                GlobalTransform::default(),
            ))
            .id();
        let _head_bone = app
            .world_mut()
            .spawn((
                Name::new("Head"),
                ChildOf(root),
                Transform::from_xyz(0.0, 1.5, 0.0),
                GlobalTransform::from_xyz(0.0, 1.5, 0.0),
            ))
            .id();
        let face_mesh = app
            .world_mut()
            .spawn((
                ChildOf(root),
                Mesh3d::default(),
                MeshMaterial3d(opaque.clone()),
                GltfMaterialName("Shinano_face".into()),
                Transform::default(),
                Visibility::Visible,
                RenderLayers::layer(8),
            ))
            .id();
        let blend_mesh = app
            .world_mut()
            .spawn((
                ChildOf(root),
                Mesh3d::default(),
                MeshMaterial3d(blend.clone()),
                GltfMaterialName("Shinano_face_alpha".into()),
                Transform::default(),
                Visibility::Visible,
                RenderLayers::layer(8),
            ))
            .id();

        app.update();

        // Both meshes converted to HirakuToonMaterial.
        let face_toon = app
            .world()
            .get::<MeshMaterial3d<HirakuToonMaterial>>(face_mesh)
            .expect("face converted")
            .0
            .clone();
        assert!(
            app.world()
                .get::<MeshMaterial3d<HirakuToonMaterial>>(blend_mesh)
                .is_some()
        );
        // Face material got head-ellipsoid anchor + shading weight override.
        let face_mat = app
            .world()
            .resource::<Assets<HirakuToonMaterial>>()
            .get(&face_toon)
            .expect("face toon asset");
        assert!((face_mat.extension.params.shade.w - 0.6).abs() < 1e-5);
        assert!(face_mat.extension.params.head_center.w > 0.5);
        assert!((face_mat.extension.params.head_center.y - 1.575).abs() < 1e-4);

        // Opaque mesh gets an outline companion; Blend mesh does NOT.
        let outline_entity = app
            .world()
            .get::<ToonOutlineLink>(face_mesh)
            .expect("opaque mesh has outline")
            .0;
        assert!(app.world().get::<ToonOutlineLink>(blend_mesh).is_none());
        assert_eq!(
            app.world().get::<RenderLayers>(outline_entity),
            Some(&RenderLayers::layer(8))
        );

        // Switching RenderLayers (offscreen -> spatial_layer) and Visibility syncs immediately.
        app.world_mut()
            .entity_mut(face_mesh)
            .insert((RenderLayers::layer(4), Visibility::Hidden));
        app.update();
        assert_eq!(
            app.world().get::<RenderLayers>(outline_entity),
            Some(&RenderLayers::layer(4))
        );
        assert_eq!(
            app.world().get::<Visibility>(outline_entity),
            Some(&Visibility::Hidden)
        );

        // Removing ToonSurfaceRoot reverts materials and despawns outline companion.
        app.world_mut()
            .entity_mut(root)
            .remove::<ToonSurfaceRoot>();
        app.update();
        assert!(
            app.world()
                .get::<MeshMaterial3d<StandardMaterial>>(face_mesh)
                .is_some()
        );
        assert!(app.world().get_entity(outline_entity).is_err());
    }
}
