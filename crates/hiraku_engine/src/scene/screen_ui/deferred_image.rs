//! A placeholder is one image binding, not a layer underneath the final artwork.
//! The pending handle belongs to this entity; a retired page cannot update its successor.
use crate::render::ui_quad::{UiQuadMaterial, UiShaderSource};
use crate::scene::{PickingInteraction, ScreenUiImageButton, ScreenUiToggle, save_preview::load_image};
use crate::ui::ScreenTexture;
use bevy::{
    asset::LoadState, platform::collections::HashMap, prelude::*,
    render::{ExtractSchedule, Render, RenderApp, render_asset::{AssetExtractionSystems, ExtractedAssets, RenderAssets, prepare_assets}, texture::GpuImage},
    ui_render::ui_material::MaterialNode,
};
use std::sync::{Arc, Mutex};

pub(super) struct Target {
    handle: Handle<Image>,
    rect: Option<Rect>,
    fallback: AssetId<Image>,
}

/// State order: normal/hover/press for a compact button; off/on for a toggle.
#[derive(Component)]
pub(crate) struct PendingImages(pub(super) [Option<Target>; 3]);

pub(super) fn mount_texture(
    server: &AssetServer, texture: &ScreenTexture, placeholder: Option<&ScreenTexture>, blocking: &mut Vec<Handle<Image>>,
) -> (Handle<Image>, Option<[f32; 4]>, Option<Target>) {
    let handle = load_image(server, &texture.path);
    let Some(placeholder) = placeholder else {
        blocking.push(handle.clone());
        return (handle, texture.rect, None);
    };
    let placeholder_image = load_image(server, &placeholder.path);
    let target = Target {
        handle, rect: texture.rect.map(super::texture_rect), fallback: placeholder_image.id(),
    };
    (placeholder_image, placeholder.rect, Some(target))
}

pub(super) const DEFAULT_GPU_UPLOAD_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GpuUploadStatus {
    Uploaded,
    Pending,
    TimedOut,
}

/// Generation-stamped GPU upload receipts, never owning a GPU texture.
pub(super) struct UploadedImagesState {
    next_generation: u64,
    invalidated_generation: HashMap<AssetId<Image>, u64>,
    uploaded_generation: HashMap<AssetId<Image>, u64>,
    awaiting_upload_since: HashMap<AssetId<Image>, bevy::platform::time::Instant>,
    upload_timeout: std::time::Duration,
}

impl Default for UploadedImagesState {
    fn default() -> Self {
        Self {
            next_generation: 0,
            invalidated_generation: HashMap::default(),
            uploaded_generation: HashMap::default(),
            awaiting_upload_since: HashMap::default(),
            upload_timeout: DEFAULT_GPU_UPLOAD_TIMEOUT,
        }
    }
}

impl UploadedImagesState {
    pub(super) fn contains(&self, id: &AssetId<Image>) -> bool {
        self.uploaded_generation.get(id).is_some_and(|&uploaded| {
            uploaded > self.invalidated_generation.get(id).copied().unwrap_or(0)
        })
    }

    pub(super) fn upload_status(
        &mut self,
        id: AssetId<Image>,
        now: bevy::platform::time::Instant,
    ) -> GpuUploadStatus {
        if self.contains(&id) {
            self.awaiting_upload_since.remove(&id);
            return GpuUploadStatus::Uploaded;
        }
        let started_at = *self.awaiting_upload_since.entry(id).or_insert(now);
        if now.saturating_duration_since(started_at) >= self.upload_timeout {
            GpuUploadStatus::TimedOut
        } else {
            GpuUploadStatus::Pending
        }
    }

    #[cfg(test)]
    pub(super) fn insert(&mut self, id: AssetId<Image>) -> bool {
        self.next_generation += 1;
        let generation = self.next_generation;
        self.awaiting_upload_since.remove(&id);
        self.uploaded_generation.insert(id, generation) != Some(generation)
    }

    fn invalidate(&mut self, id: AssetId<Image>) {
        self.next_generation += 1;
        self.invalidated_generation.insert(id, self.next_generation);
        self.uploaded_generation.remove(&id);
        self.awaiting_upload_since.remove(&id);
    }

    fn begin_extract(&mut self, id: AssetId<Image>) -> u64 {
        self.next_generation += 1;
        self.uploaded_generation.remove(&id);
        self.next_generation
    }

    fn publish_extract(&mut self, id: AssetId<Image>, extract_gen: u64) {
        if extract_gen > self.invalidated_generation.get(&id).copied().unwrap_or(0) {
            self.uploaded_generation.insert(id, extract_gen);
            self.awaiting_upload_since.remove(&id);
        }
    }
}

/// GPU upload receipts published after `prepare_assets::<GpuImage>`.
///
/// `Assets<Image>` reports CPU residency; render extraction and texture upload
/// happen in `RenderApp` and may be deferred by the per-frame upload budget.
/// Gating UI promotion on this set ensures a newly revealed mount draws with
/// its final image before its first render, including transparent atlas regions.
#[derive(Resource, Clone, Default)]
pub(crate) struct UploadedImages(
    Arc<Mutex<UploadedImagesState>>,
    Arc<Mutex<bevy::ecs::message::MessageCursor<AssetEvent<Image>>>>,
);

impl UploadedImages {
    pub(crate) fn is_uploaded(&self, id: AssetId<Image>) -> bool {
        self.0
            .try_lock()
            .is_ok_and(|uploaded| uploaded.contains(&id))
    }

    /// Evaluates GPU upload readiness for a CPU-resident `RENDER_WORLD` image against a monotonic
    /// upload deadline so an image that never receives a GPU receipt terminates cleanly.
    pub(crate) fn upload_status(&self, id: AssetId<Image>) -> GpuUploadStatus {
        let now = bevy::platform::time::Instant::now();
        match self.0.try_lock() {
            Ok(mut uploaded) => uploaded.upload_status(id, now),
            Err(_) => GpuUploadStatus::Pending,
        }
    }

    #[cfg(test)]
    pub(crate) fn set_upload_timeout_for_test(&self, timeout: std::time::Duration) {
        self.0.lock().unwrap().upload_timeout = timeout;
    }

    pub(crate) fn invalidate_many(&self, ids: impl IntoIterator<Item = AssetId<Image>>) {
        let mut uploaded = self.0.lock().expect("GPU upload receipts");
        for id in ids {
            uploaded.invalidate(id);
        }
    }

    #[cfg(test)]
    pub(crate) fn mark_uploaded_for_test(&self, id: AssetId<Image>) {
        self.0.lock().unwrap().insert(id);
    }
}

#[derive(Resource, Default)]
struct UploadQueue(HashMap<AssetId<Image>, u64>);

pub(crate) fn install(app: &mut App) {
    if app.get_sub_app(RenderApp).is_some() {
        let uploads = UploadedImages::default();
        app.insert_resource(uploads.clone());
        app.sub_app_mut(RenderApp)
            .insert_resource(uploads)
            .init_resource::<UploadQueue>()
            .add_systems(ExtractSchedule, track_uploads.after(AssetExtractionSystems))
            .add_systems(Render, publish_uploads.after(prepare_assets::<GpuImage>));
    }
    app.add_systems(
        PreUpdate,
        invalidate_modified_uploads.after(bevy::asset::AssetTrackingSystems),
    );
    app.add_systems(
        PostUpdate,
        (
            invalidate_modified_uploads.after(bevy::asset::AssetEventSystems),
            wake_visible_loads
                .after(bevy::camera::visibility::VisibilitySystems::VisibilityPropagate)
                .in_set(crate::HirakuRuntimeSystems)
                .run_if(crate::scene::clock::foreground),
        ),
    );
}

pub(crate) fn invalidate_modified_uploads(
    events: Option<Res<Messages<AssetEvent<Image>>>>,
    uploads: Option<Res<UploadedImages>>,
) {
    let (Some(events), Some(uploads)) = (events, uploads) else {
        return;
    };
    let mut cursor = uploads.1.lock().expect("image asset event cursor");
    let mut invalidated = Vec::new();
    for event in cursor.read(&events) {
        if let AssetEvent::Modified { id }
        | AssetEvent::Removed { id }
        | AssetEvent::Unused { id } = event
        {
            invalidated.push(*id);
        }
    }
    drop(cursor);
    if !invalidated.is_empty() {
        uploads.invalidate_many(invalidated);
    }
}

fn track_uploads(
    changes: Res<ExtractedAssets<GpuImage>>,
    mut queue: ResMut<UploadQueue>,
    uploads: Res<UploadedImages>,
) {
    if changes.added.is_empty() && changes.modified.is_empty() && changes.removed.is_empty() {
        return;
    }
    let mut uploaded = uploads.0.lock().expect("GPU upload receipts");
    for id in &changes.removed {
        queue.0.remove(id);
        uploaded.invalidate(*id);
    }
    for id in changes.modified.iter().chain(changes.added.iter()) {
        let extract_gen = uploaded.begin_extract(*id);
        if changes
            .extracted
            .iter()
            .any(|(extracted_id, _)| extracted_id == id)
        {
            queue.0.insert(*id, extract_gen);
        } else {
            queue.0.remove(id);
        }
    }
}

// Publish on the frame that prepared the texture, even if the runner sleeps
// immediately afterwards. A later mount need not render a probe frame first.
fn publish_uploads(
    gpu: Res<RenderAssets<GpuImage>>,
    mut queue: ResMut<UploadQueue>,
    uploads: Res<UploadedImages>,
) {
    publish_uploaded_ids(&mut queue, &uploads, |id| gpu.get(id).is_some());
}

fn publish_uploaded_ids(
    queue: &mut UploadQueue,
    uploads: &UploadedImages,
    is_prepared: impl Fn(AssetId<Image>) -> bool,
) {
    if queue.0.is_empty() {
        return;
    }
    let mut uploaded = uploads.0.lock().expect("GPU upload receipts");
    queue.0.retain(|&id, &mut extract_gen| {
        if is_prepared(id) {
            uploaded.publish_extract(id, extract_gen);
            false
        } else {
            true
        }
    });
}

pub(crate) fn promote(
    mut commands: Commands, assets: Res<Assets<Image>>, server: Res<AssetServer>,
    uploads: Option<Res<UploadedImages>>, mut materials: Option<ResMut<Assets<UiQuadMaterial>>>,
    shaders: Option<Res<Assets<Shader>>>,
    focus: Option<Res<crate::scene::focus::Selection>>,
    mut pending: Query<(Entity, &mut PendingImages, Option<&mut ImageNode>, Option<&MaterialNode<UiQuadMaterial>>, Option<&UiShaderSource>, Option<&mut ScreenUiToggle>, Option<&mut ScreenUiImageButton>, Option<&PickingInteraction>)>,
    mut redraw: crate::redraw::Redraw,
) {
    if pending.is_empty() { return; }
    let Ok(mut uploaded) = uploads.as_ref().map(|uploads| uploads.0.try_lock()).transpose() else {
        return; // Never wait for the render thread on a page turn.
    };
    let now = bevy::platform::time::Instant::now();
    // Headless consumers have no render world: decoding is their last stage.
    let ready = |uploaded: &Option<std::sync::MutexGuard<'_, UploadedImagesState>>, id| {
        uploaded
            .as_ref()
            .map_or_else(|| assets.contains(id), |u| u.contains(&id))
    };
    let failed = |uploaded: &mut Option<std::sync::MutexGuard<'_, UploadedImagesState>>, id| {
        if matches!(server.get_load_state(id), Some(LoadState::Failed(_))) {
            return true;
        }
        assets.get(id).is_some_and(|img| {
            img.asset_usage
                .contains(bevy::asset::RenderAssetUsages::RENDER_WORLD)
                && uploaded
                    .as_mut()
                    .is_some_and(|u| u.upload_status(id, now) == GpuUploadStatus::TimedOut)
        })
    };
    for (entity, mut work, mut image, material, shader, mut toggle, mut button, interaction) in &mut pending {
        for (index, slot) in work.0.iter_mut().enumerate() {
            let Some(target) = slot else { continue; };
            let shader_ready = shader.is_none_or(|source| {
                shaders.as_ref().is_some_and(|shaders| shaders.contains(&source.shader))
                    && source.textures.iter().all(|texture| ready(&uploaded, texture.id()))
            });
            if !ready(&uploaded, target.handle.id()) || !shader_ready {
                // Retain the placeholder on failure. Keep the runner awake until even
                // a cold placeholder is renderable (or has failed independently).
                let target_id = target.handle.id();
                let fallback_id = target.fallback;
                let unusable = failed(&mut uploaded, target_id) || shader.is_some_and(|source| {
                    matches!(server.get_load_state(source.shader.id()), Some(LoadState::Failed(_)))
                        || source.textures.iter().any(|texture| failed(&mut uploaded, texture.id()))
                });
                if unusable && (ready(&uploaded, fallback_id) || failed(&mut uploaded, fallback_id)) {
                    if shader.is_some() { commands.entity(entity).try_remove::<UiShaderSource>(); }
                    *slot = None;
                    redraw.request();
                }
                continue;
            }
            let target = slot.take().expect("pending target");
            if let Some(button) = button.as_deref_mut() {
                match index {
                    0 => { button.normal_texture = target.handle.clone(); button.normal_rect = target.rect; }
                    1 => { button.hovered_texture = Some(target.handle.clone()); button.hovered_rect = target.rect; }
                    _ => { button.pressed_texture = Some(target.handle.clone()); button.pressed_rect = target.rect; }
                }
                let interaction = crate::scene::focus::interaction(focus.as_deref(), entity, interaction.copied().unwrap_or_default());
                if super::image_button_art_state(button, interaction) != index { continue; }
            }
            if let Some(toggle) = toggle.as_deref_mut() {
                let checked = index == 1;
                if checked {
                    toggle.checked_texture = target.handle.clone();
                    toggle.checked_rect = target.rect;
                } else {
                    toggle.unchecked_texture = target.handle.clone();
                    toggle.unchecked_rect = target.rect;
                }
                if toggle.checked != checked { continue; }
            }
            if let Some(image) = image.as_deref_mut() {
                image.image = target.handle;
                image.rect = target.rect;
            } else if let Some(mut material) = material.and_then(|node| materials.as_mut()?.get_mut(&node.0)) {
                // The timeline may already have ended. Bind the authored shader
                // at the current sample without restarting its clock or geometry.
                if let Some(source) = shader {
                    material.shader = Some(source.shader.clone());
                    material.blend = source.blend;
                    material.alpha_blend = source.alpha_blend;
                    material.parameters = crate::render::ui_quad::shader_parameters(&source.keys, material.clock.x as f64);
                    material.custom_uniform = source.custom_uniform.clone();
                }
                let aux = |i| shader.and_then(|s| s.textures.get(i)).unwrap_or(&target.handle).clone();
                material.texture1 = aux(0);
                material.texture2 = aux(1);
                material.texture3 = aux(2);
                material.image = target.handle;
                material.image_pixel_rect = target.rect;
            }
            redraw.request();
        }
        if work.0.iter().all(Option::is_none) {
            commands.entity(entity).try_remove::<PendingImages>();
        }
    }
}

fn wake_visible_loads(
    pending: Query<(Entity, &InheritedVisibility), With<PendingImages>>,
    nodes: Query<(&Node, Option<&ChildOf>)>, mut redraw: crate::redraw::Redraw,
) {
    // Do not spin while a modal or an inactive button state hides the artwork.
    // Check after propagation so unhiding a previously sleeping mount arms it again.
    if pending.iter().any(|(mut entity, visible)| {
        if !visible.get() { return false; }
        while let Ok((node, parent)) = nodes.get(entity) {
            if node.display == Display::None { return false; }
            let Some(parent) = parent else { break; };
            entity = parent.parent();
        }
        true
    }) {
        redraw.request_after(std::time::Duration::from_millis(16));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deferred_mount_excludes_both_images_from_the_screen_gate() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default())).init_asset::<Image>();
        let server = app.world().resource::<AssetServer>();
        let real = ScreenTexture { path: "page.png".into(), rect: Some([0., 0., 64., 48.]) };
        let fallback = ScreenTexture { path: "chrome.png".into(), rect: Some([64., 0., 16., 16.]) };
        let mut gate = Vec::new();
        let (initial, rect, pending) = mount_texture(server, &real, Some(&fallback), &mut gate);
        assert!(gate.is_empty());
        assert_eq!(rect, fallback.rect);
        let pending = pending.unwrap();
        assert_eq!(pending.fallback, initial.id());
        assert_eq!(pending.rect, real.rect.map(super::super::texture_rect));
        let (ordinary, rect, pending) = mount_texture(server, &real, None, &mut gate);
        assert_eq!(gate, [ordinary]);
        assert_eq!(rect, real.rect);
        assert!(pending.is_none());
    }

    #[test]
    fn finished_quad_promotes_the_atlas_binding_without_restarting_its_shader() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>().init_asset::<Shader>().init_asset::<UiQuadMaterial>()
            .init_resource::<UploadedImages>().add_systems(Update, promote);
        let [fallback, real, auxiliary] = std::array::from_fn(|_| {
            app.world_mut().resource_mut::<Assets<Image>>().add(Image::default())
        });
        let shader = app.world_mut().resource_mut::<Assets<Shader>>().add(
            Shader::from_wgsl("@compute @workgroup_size(1) fn main() {}", "test.wgsl"),
        );
        let material = app.world_mut().resource_mut::<Assets<UiQuadMaterial>>().add(UiQuadMaterial {
            image: fallback.clone(), image_pixel_rect: None, image_uv_rect: Vec4::ONE,
            texture1: fallback.clone(), texture2: fallback.clone(), texture3: fallback.clone(),
            sampling: UVec4::ZERO, color: LinearRgba::WHITE, uv_u: Vec4::X, uv_v: Vec4::Y,
            parameters: Vec4::ZERO, clock: Vec4::X, custom_uniform: None, shader: None,
            blend: default(), alpha_blend: default(),
        });
        let rect = Some(Rect::from_corners(Vec2::splat(4.), Vec2::splat(8.)));
        let entity = app.world_mut().spawn((
            MaterialNode(material.clone()),
            UiShaderSource {
                shader: shader.clone(), textures: vec![auxiliary.clone()],
                keys: vec![crate::ui::UiShaderKeyframe::At(0., 1., 2., 3., 4.)],
                blend: crate::ui::UiShaderBlend::Multiply, alpha_blend: default(),
                custom_uniform: None,
            },
            PendingImages([Some(Target { handle: real.clone(), rect, fallback: fallback.id() }), None, None]),
        )).id();
        app.world().resource::<UploadedImages>().0.lock().unwrap().insert(real.id());
        app.update();
        assert_eq!(app.world().resource::<Assets<UiQuadMaterial>>().get(&material).unwrap().image, fallback);
        app.world().resource::<UploadedImages>().0.lock().unwrap().insert(auxiliary.id());
        app.update();
        let m = app.world().resource::<Assets<UiQuadMaterial>>().get(&material).unwrap();
        assert_eq!((&m.image, m.image_pixel_rect, &m.texture1, &m.texture2, &m.texture3), (&real, rect, &auxiliary, &real, &real));
        assert_eq!(m.shader.as_ref(), Some(&shader));
        assert_eq!(m.parameters, Vec4::new(1., 2., 3., 4.));
        assert_eq!(m.clock, Vec4::X);
        assert!(app.world().get::<PendingImages>(entity).is_none());
    }

    #[test]
    fn warm_and_late_uploads_replace_only_their_mounted_image() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .init_resource::<UploadedImages>()
            .add_systems(Update, promote);
        let [fallback, old, current, cached] = std::array::from_fn(|_| {
            app.world_mut().resource_mut::<Assets<Image>>().add(Image::default())
        });
        let rect = Some(Rect::from_corners(Vec2::splat(8.), Vec2::splat(16.)));
        let mount = |world: &mut World, handle: &Handle<Image>| {
            world.spawn((
                ImageNode::new(fallback.clone()),
                PendingImages([Some(Target { handle: handle.clone(), rect, fallback: fallback.id() }), None, None]),
            )).id()
        };
        app.world().resource::<UploadedImages>().0.lock().unwrap().insert(cached.id());
        let warm = mount(app.world_mut(), &cached);
        let first_page = mount(app.world_mut(), &old);
        app.update();
        assert_eq!(app.world().get::<ImageNode>(warm).unwrap().image, cached);
        assert!(app.world().get::<PendingImages>(warm).is_none());
        assert_eq!(app.world().get::<ImageNode>(first_page).unwrap().image, fallback);
        app.world_mut().despawn(first_page);
        let second_page = mount(app.world_mut(), &current);
        app.world().resource::<UploadedImages>().0.lock().unwrap().insert(old.id());
        app.update();
        assert_eq!(app.world().get::<ImageNode>(second_page).unwrap().image, fallback);
        app.world().resource::<UploadedImages>().0.lock().unwrap().insert(current.id());
        app.update();
        let artwork = app.world().get::<ImageNode>(second_page).unwrap();
        assert_eq!((artwork.image.id(), artwork.rect), (current.id(), rect));
        assert!(app.world().get::<PendingImages>(second_page).is_none());
    }

    #[test]
    fn asset_modified_invalidates_uploaded_receipt_until_reextracted_and_reuploaded() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .init_resource::<UploadedImages>()
            .add_systems(PreUpdate, invalidate_modified_uploads)
            .add_systems(Update, promote)
            .add_systems(
                PostUpdate,
                invalidate_modified_uploads.after(bevy::asset::AssetEventSystems),
            );

        let fallback = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(Image::default());
        let hot = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(Image::default());
        app.world()
            .resource::<UploadedImages>()
            .mark_uploaded_for_test(fallback.id());
        app.world()
            .resource::<UploadedImages>()
            .mark_uploaded_for_test(hot.id());
        app.update();
        assert!(
            app.world()
                .resource::<UploadedImages>()
                .is_uploaded(hot.id())
        );

        // 1. Modifying the Image in-place (hot-reload) emits AssetEvent::Modified and
        //    immediately invalidates the cached UploadedImages entry so a subsequent mount
        //    waits on its placeholder instead of binding a stale GPU receipt.
        app.world_mut()
            .resource_mut::<Assets<Image>>()
            .insert(hot.id(), Image::default())
            .expect("replace hot-reloaded image");
        app.update();
        assert!(
            !app.world()
                .resource::<UploadedImages>()
                .is_uploaded(hot.id()),
            "AssetEvent::Modified must invalidate stale GPU upload receipt"
        );

        let mounted = app
            .world_mut()
            .spawn((
                ImageNode::new(fallback.clone()),
                PendingImages([
                    Some(Target {
                        handle: hot.clone(),
                        rect: None,
                        fallback: fallback.id(),
                    }),
                    None,
                    None,
                ]),
            ))
            .id();
        app.update();
        assert_eq!(
            app.world().get::<ImageNode>(mounted).unwrap().image,
            fallback,
            "modified image must remain on placeholder until re-uploaded to RenderApp"
        );

        // 2. Verify RenderApp ExtractSchedule + Render tracking on modified assets:
        //    - Modified + extracted queues re-upload and keeps `is_uploaded == false` while
        //      prepare_assets defers upload, then flips `is_uploaded == true` once prepared.
        //    - Modified without extraction (e.g. non-RENDER_WORLD) invalidates without queuing.
        let mut render_world = World::new();
        let uploads = app.world().resource::<UploadedImages>().clone();
        uploads.mark_uploaded_for_test(hot.id());
        let mut extracted = ExtractedAssets::<GpuImage>::default();
        extracted.modified.insert(hot.id());
        render_world.insert_resource(uploads.clone());
        render_world.insert_resource(UploadQueue::default());
        render_world.insert_resource(extracted);
        bevy::ecs::system::RunSystemOnce::run_system_once(&mut render_world, track_uploads)
            .expect("track modified without extraction");
        assert!(!uploads.is_uploaded(hot.id()));
        assert!(render_world.resource::<UploadQueue>().0.is_empty());

        uploads.mark_uploaded_for_test(hot.id());
        {
            let mut changes = render_world.resource_mut::<ExtractedAssets<GpuImage>>();
            changes.modified.insert(hot.id());
            changes.added.insert(hot.id());
            changes.extracted.push((hot.id(), Image::default()));
        }
        bevy::ecs::system::RunSystemOnce::run_system_once(&mut render_world, track_uploads)
            .expect("track modified + extracted");
        assert!(
            !uploads.is_uploaded(hot.id()),
            "extraction of modified image must clear stale receipt before prepare_assets runs"
        );
        assert!(render_world.resource::<UploadQueue>().0.contains_key(&hot.id()));

        // Deferred by upload byte budget -> still not uploaded.
        {
            let mut queue = render_world.resource_mut::<UploadQueue>();
            publish_uploaded_ids(&mut queue, &uploads, |_| false);
        }
        assert!(!uploads.is_uploaded(hot.id()));

        // GPU prepare finishes -> receipt is republished and MainWorld promotes the target!
        {
            let mut queue = render_world.resource_mut::<UploadQueue>();
            publish_uploaded_ids(&mut queue, &uploads, |id| id == hot.id());
        }
        assert!(uploads.is_uploaded(hot.id()));
        app.update();
        assert_eq!(app.world().get::<ImageNode>(mounted).unwrap().image, hot);
        assert!(app.world().get::<PendingImages>(mounted).is_none());
    }

    #[test]
    fn upload_published_between_post_update_and_next_pre_update_stays_ready() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<Shader>()
            .init_resource::<UploadedImages>()
            .add_systems(PreUpdate, invalidate_modified_uploads)
            .add_systems(Update, promote)
            .add_systems(
                PostUpdate,
                invalidate_modified_uploads.after(bevy::asset::AssetEventSystems),
            );

        let fallback = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(Image::default());
        let hot = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(Image::default());
        let uploads = app.world().resource::<UploadedImages>().clone();
        uploads.mark_uploaded_for_test(fallback.id());
        uploads.mark_uploaded_for_test(hot.id());
        app.update();
        assert!(uploads.is_uploaded(hot.id()));

        let mounted = app
            .world_mut()
            .spawn((
                ImageNode::new(fallback.clone()),
                PendingImages([
                    Some(Target {
                        handle: hot.clone(),
                        rect: None,
                        fallback: fallback.id(),
                    }),
                    None,
                    None,
                ]),
            ))
            .id();

        // Frame N: modify `hot` before `PostUpdate` flushes `AssetEvent::Modified`.
        // `PostUpdate::invalidate_modified_uploads` consumes the event and invalidates the old receipt.
        app.world_mut()
            .resource_mut::<Assets<Image>>()
            .insert(hot.id(), Image::default())
            .expect("hot-reload image on Frame N");
        app.update();
        assert!(
            !uploads.is_uploaded(hot.id()),
            "Frame N PostUpdate must invalidate old GPU upload receipt"
        );

        // End of Frame N (between Frame N PostUpdate and Frame N+1 PreUpdate!):
        // RenderApp extracts and publishes the freshly uploaded GpuImage receipt while
        // MainWorld's `Messages<AssetEvent<Image>>` still retains Frame N's `Modified` event.
        let mut render_world = World::new();
        let mut extracted = ExtractedAssets::<GpuImage>::default();
        extracted.modified.insert(hot.id());
        extracted.extracted.push((hot.id(), Image::default()));
        render_world.insert_resource(uploads.clone());
        render_world.insert_resource(UploadQueue::default());
        render_world.insert_resource(extracted);
        bevy::ecs::system::RunSystemOnce::run_system_once(&mut render_world, track_uploads)
            .expect("Frame N ExtractSchedule track_uploads");
        {
            let mut queue = render_world.resource_mut::<UploadQueue>();
            publish_uploaded_ids(&mut queue, &uploads, |id| id == hot.id());
        }
        assert!(
            uploads.is_uploaded(hot.id()),
            "Frame N Render publish_uploads must mark image uploaded"
        );

        // Frame N+1: `PreUpdate::invalidate_modified_uploads` runs BEFORE `Messages` rotates out
        // Frame N's retained `AssetEvent::Modified`. Because `PreUpdate` and `PostUpdate` share one
        // cursor (and receipts are generation-stamped), it MUST NOT re-invalidate the fresh receipt!
        app.update();
        assert!(
            uploads.is_uploaded(hot.id()),
            "Frame N+1 PreUpdate must not re-invalidate a receipt published at end of Frame N"
        );
        let mut readiness_state: bevy::ecs::system::SystemState<super::super::OverlayReadiness> =
            bevy::ecs::system::SystemState::new(app.world_mut());
        let readiness = readiness_state.get(app.world()).unwrap();
        assert_eq!(
            readiness.images_readiness(std::slice::from_ref(&hot)),
            super::super::AssetReadiness::Ready,
            "OverlayReadiness must transition to Ready instead of sticking in Pending"
        );
        assert_eq!(app.world().get::<ImageNode>(mounted).unwrap().image, hot);
        assert!(app.world().get::<PendingImages>(mounted).is_none());

        // Pipelined guard: an older in-flight extraction generation must never overwrite a newer
        // MainWorld invalidation if a second modification arrives before prepare_assets finishes.
        {
            let mut changes = render_world.resource_mut::<ExtractedAssets<GpuImage>>();
            changes.modified.insert(hot.id());
            changes.extracted.push((hot.id(), Image::default()));
        }
        bevy::ecs::system::RunSystemOnce::run_system_once(&mut render_world, track_uploads)
            .expect("older extraction queued");
        uploads.invalidate_many([hot.id()]);
        {
            let mut queue = render_world.resource_mut::<UploadQueue>();
            publish_uploaded_ids(&mut queue, &uploads, |id| id == hot.id());
        }
        assert!(
            !uploads.is_uploaded(hot.id()),
            "stale extraction generation must not mark a newer modification as uploaded"
        );
    }

    #[test]
    fn unextracted_cpu_resident_image_times_out_cleanly_in_overlay_readiness() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<Shader>()
            .init_resource::<UploadedImages>();

        let uploads = app.world().resource::<UploadedImages>().clone();
        uploads.set_upload_timeout_for_test(std::time::Duration::from_millis(20));

        let unextracted = app
            .world_mut()
            .resource_mut::<Assets<Image>>()
            .add(Image::default());

        let mut readiness_state: bevy::ecs::system::SystemState<super::super::OverlayReadiness> =
            bevy::ecs::system::SystemState::new(app.world_mut());
        {
            let readiness = readiness_state.get(app.world()).unwrap();
            assert_eq!(
                readiness.images_readiness(std::slice::from_ref(&unextracted)),
                super::super::AssetReadiness::Pending,
                "first observation within upload budget starts Pending"
            );
        }

        std::thread::sleep(std::time::Duration::from_millis(30));

        {
            let readiness = readiness_state.get(app.world()).unwrap();
            assert!(
                matches!(
                    readiness.images_readiness(std::slice::from_ref(&unextracted)),
                    super::super::AssetReadiness::Failed(ref msg) if msg.contains("GPU upload")
                ),
                "CPU-resident image that never receives a GPU upload receipt must transition to Failed instead of staying Pending forever"
            );
        }
    }
}
