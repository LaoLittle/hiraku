//! A placeholder is one image binding, not a layer underneath the final artwork.
//! The pending handle belongs to this entity; a retired page cannot update its successor.
use crate::render::ui_quad::{UiQuadMaterial, UiShaderSource};
use crate::scene::{
    PickingInteraction, ScreenUiImageButton, ScreenUiToggle,
    save_preview::{SavePreviewCache, load_image},
};
use crate::ui::ScreenTexture;
use bevy::{
    asset::LoadState,
    platform::collections::HashMap,
    prelude::*,
    render::{
        ExtractSchedule, MainWorld, Render, RenderApp,
        render_asset::{AssetExtractionSystems, ExtractedAssets, RenderAssets, prepare_assets},
        texture::GpuImage,
    },
    ui_render::ui_material::MaterialNode,
};

pub(super) struct Target {
    handle: Handle<Image>,
    rect: Option<Rect>,
    fallback: AssetId<Image>,
}

/// State order: normal/hover/press for a compact button; off/on for a toggle.
#[derive(Component)]
pub(crate) struct PendingImages(pub(super) [Option<Target>; 3]);

pub(super) fn mount_texture(
    server: &AssetServer,
    mut preview_cache: Option<&mut SavePreviewCache>,
    texture: &ScreenTexture,
    placeholder: Option<&ScreenTexture>,
    blocking: &mut Vec<Handle<Image>>,
) -> (Handle<Image>, Option<[f32; 4]>, Option<Target>) {
    let handle = load_image(
        server,
        preview_cache.as_mut().map(|c| &mut **c),
        &texture.path,
    );
    let Some(placeholder) = placeholder else {
        blocking.push(handle.clone());
        return (handle, texture.rect, None);
    };
    let placeholder_image = load_image(server, preview_cache, &placeholder.path);
    let target = Target {
        handle,
        rect: texture.rect.map(super::texture_rect),
        fallback: placeholder_image.id(),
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

/// `MainWorld`-only cursor tracking `AssetEvent<Image>` across `PreUpdate` and `PostUpdate`
/// without locking.
#[derive(Resource, Default)]
pub(crate) struct ImageEventCursor(bevy::ecs::message::MessageCursor<AssetEvent<Image>>);

/// Generation-stamped GPU upload receipts stored directly on `MainWorld`, never owning a GPU texture.
pub(super) struct UploadedImagesState {
    next_generation: u64,
    invalidated_generation: HashMap<AssetId<Image>, u64>,
    uploaded_generation: HashMap<AssetId<Image>, u64>,
    upload_timeout: std::time::Duration,
}

impl Default for UploadedImagesState {
    fn default() -> Self {
        Self {
            next_generation: 0,
            invalidated_generation: HashMap::default(),
            uploaded_generation: HashMap::default(),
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

    #[cfg(test)]
    pub(super) fn insert(&mut self, id: AssetId<Image>) -> bool {
        self.next_generation += 1;
        let generation = self.next_generation;
        self.uploaded_generation.insert(id, generation) != Some(generation)
    }

    fn invalidate(&mut self, id: AssetId<Image>) {
        self.next_generation += 1;
        self.invalidated_generation.insert(id, self.next_generation);
        self.uploaded_generation.remove(&id);
    }

    fn begin_extract(&mut self, id: AssetId<Image>) -> u64 {
        self.next_generation += 1;
        self.invalidated_generation.insert(id, self.next_generation);
        self.next_generation += 1;
        self.uploaded_generation.remove(&id);
        self.next_generation
    }

    fn publish_extract(&mut self, id: AssetId<Image>, extract_gen: u64) -> bool {
        if extract_gen > self.invalidated_generation.get(&id).copied().unwrap_or(0) {
            self.uploaded_generation.insert(id, extract_gen);
            true
        } else {
            false
        }
    }
}

/// GPU upload receipts published after `prepare_assets::<GpuImage>` via a lock-free channel
/// and drained into `MainWorld` ECS state.
///
/// `Assets<Image>` reports CPU residency; render extraction and texture upload
/// happen in `RenderApp` and may be deferred by the per-frame upload budget.
/// Gating UI promotion on this set ensures a newly revealed mount draws with
/// its final image before its first render, including transparent atlas regions.
#[derive(Resource)]
pub(crate) struct UploadedImages {
    state: UploadedImagesState,
    rx: crossbeam_channel::Receiver<(AssetId<Image>, u64)>,
    awaiting_upload_since:
        arc_swap::ArcSwap<HashMap<AssetId<Image>, bevy::platform::time::Instant>>,
    #[cfg(test)]
    test_uploaded: arc_swap::ArcSwap<bevy::platform::collections::HashSet<AssetId<Image>>>,
}

impl Default for UploadedImages {
    fn default() -> Self {
        let (_tx, rx) = crossbeam_channel::unbounded();
        Self {
            state: UploadedImagesState::default(),
            rx,
            awaiting_upload_since: arc_swap::ArcSwap::from_pointee(HashMap::default()),
            #[cfg(test)]
            test_uploaded: arc_swap::ArcSwap::from_pointee(Default::default()),
        }
    }
}

impl UploadedImages {
    pub(crate) fn channel() -> (Self, crossbeam_channel::Sender<(AssetId<Image>, u64)>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let uploads = Self {
            state: UploadedImagesState::default(),
            rx,
            awaiting_upload_since: arc_swap::ArcSwap::from_pointee(HashMap::default()),
            #[cfg(test)]
            test_uploaded: arc_swap::ArcSwap::from_pointee(Default::default()),
        };
        (uploads, tx)
    }

    pub(crate) fn is_uploaded(&self, id: AssetId<Image>) -> bool {
        #[cfg(test)]
        if self.test_uploaded.load().contains(&id) {
            return true;
        }
        self.state.contains(&id)
    }

    /// Evaluates GPU upload readiness for a CPU-resident `RENDER_WORLD` image against a monotonic
    /// upload deadline so an image that never receives a GPU receipt terminates cleanly.
    pub(crate) fn upload_status(&self, id: AssetId<Image>) -> GpuUploadStatus {
        self.upload_status_at(id, bevy::platform::time::Instant::now())
    }

    fn upload_status_at(
        &self,
        id: AssetId<Image>,
        now: bevy::platform::time::Instant,
    ) -> GpuUploadStatus {
        if self.is_uploaded(id) {
            return GpuUploadStatus::Uploaded;
        }
        let started_at = if let Some(&started) = self.awaiting_upload_since.load().get(&id) {
            started
        } else {
            let mut recorded = now;
            self.awaiting_upload_since.rcu(|current| {
                let mut next = (**current).clone();
                recorded = *next.entry(id).or_insert(now);
                next
            });
            recorded
        };
        if now.saturating_duration_since(started_at) >= self.state.upload_timeout {
            GpuUploadStatus::TimedOut
        } else {
            GpuUploadStatus::Pending
        }
    }

    fn clear_awaiting_upload(&self, id: AssetId<Image>) {
        if self.awaiting_upload_since.load().contains_key(&id) {
            self.awaiting_upload_since.rcu(|current| {
                let mut next = (**current).clone();
                next.remove(&id);
                next
            });
        }
    }

    #[cfg(test)]
    fn clear_test_uploaded(&self, id: AssetId<Image>) {
        if self.test_uploaded.load().contains(&id) {
            self.test_uploaded.rcu(|current| {
                let mut next = (**current).clone();
                next.remove(&id);
                next
            });
        }
    }

    pub(crate) fn has_pending_receipts(&self) -> bool {
        !self.rx.is_empty()
    }

    pub(crate) fn drain_receipts(&mut self) -> bool {
        let mut any = false;
        while let Ok((id, extract_gen)) = self.rx.try_recv() {
            if self.state.publish_extract(id, extract_gen) {
                self.clear_awaiting_upload(id);
                any = true;
            }
        }
        any
    }

    fn invalidate_one(&mut self, id: AssetId<Image>) {
        self.state.invalidate(id);
        self.clear_awaiting_upload(id);
        #[cfg(test)]
        self.clear_test_uploaded(id);
    }

    pub(crate) fn invalidate_many(&mut self, ids: impl IntoIterator<Item = AssetId<Image>>) {
        for id in ids {
            self.invalidate_one(id);
        }
    }

    fn begin_extract(&mut self, id: AssetId<Image>) -> u64 {
        #[cfg(test)]
        self.clear_test_uploaded(id);
        self.state.begin_extract(id)
    }

    #[cfg(test)]
    pub(crate) fn set_upload_timeout_for_test(&mut self, timeout: std::time::Duration) {
        self.state.upload_timeout = timeout;
    }

    #[cfg(test)]
    pub(crate) fn mark_uploaded_for_test(&self, id: AssetId<Image>) {
        self.clear_awaiting_upload(id);
        self.test_uploaded.rcu(|current| {
            let mut next = (**current).clone();
            next.insert(id);
            next
        });
    }
}

#[derive(Resource)]
struct RenderUploadTracker {
    pending: HashMap<AssetId<Image>, u64>,
    tx: crossbeam_channel::Sender<(AssetId<Image>, u64)>,
}

impl RenderUploadTracker {
    fn new(tx: crossbeam_channel::Sender<(AssetId<Image>, u64)>) -> Self {
        Self {
            pending: HashMap::default(),
            tx,
        }
    }
}

pub(crate) fn install(app: &mut App) {
    app.init_resource::<ImageEventCursor>();
    if app.get_sub_app(RenderApp).is_some() {
        let (uploads, tx) = UploadedImages::channel();
        app.insert_resource(uploads);
        app.sub_app_mut(RenderApp)
            .insert_resource(RenderUploadTracker::new(tx))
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
    mut cursor: Option<ResMut<ImageEventCursor>>,
    mut uploads: Option<ResMut<UploadedImages>>,
) {
    if uploads.as_ref().is_some_and(|u| u.has_pending_receipts())
        && let Some(uploads) = uploads.as_deref_mut()
    {
        uploads.drain_receipts();
    }
    let (Some(events), Some(cursor), Some(uploads)) = (events, cursor.as_deref_mut(), uploads)
    else {
        return;
    };
    let mut invalidated = Vec::new();
    for event in cursor.0.read(&events) {
        if let AssetEvent::Modified { id }
        | AssetEvent::Removed { id }
        | AssetEvent::Unused { id } = event
        {
            invalidated.push(*id);
        }
    }
    if !invalidated.is_empty() {
        let mut uploads = uploads;
        uploads.invalidate_many(invalidated);
    }
}

fn track_uploads(
    changes: Res<ExtractedAssets<GpuImage>>,
    mut tracker: ResMut<RenderUploadTracker>,
    mut main_world: ResMut<MainWorld>,
) {
    let Some(mut uploads) = main_world.get_resource_mut::<UploadedImages>() else {
        return;
    };
    if uploads.has_pending_receipts() {
        uploads.drain_receipts();
    }
    if changes.added.is_empty() && changes.modified.is_empty() && changes.removed.is_empty() {
        return;
    }
    for id in &changes.removed {
        tracker.pending.remove(id);
        uploads.invalidate_one(*id);
    }
    for id in changes.modified.iter().chain(changes.added.iter()) {
        let extract_gen = uploads.begin_extract(*id);
        if changes
            .extracted
            .iter()
            .any(|(extracted_id, _)| extracted_id == id)
        {
            tracker.pending.insert(*id, extract_gen);
        } else {
            tracker.pending.remove(id);
        }
    }
}

// Publish on the frame that prepared the texture, even if the runner sleeps
// immediately afterwards. A later mount need not render a probe frame first.
fn publish_uploads(
    gpu: Res<RenderAssets<GpuImage>>,
    mut tracker: ResMut<RenderUploadTracker>,
) {
    publish_uploaded_ids(&mut tracker, |id| gpu.get(id).is_some());
}

fn publish_uploaded_ids(
    tracker: &mut RenderUploadTracker,
    is_prepared: impl Fn(AssetId<Image>) -> bool,
) {
    if tracker.pending.is_empty() {
        return;
    }
    let tx = &tracker.tx;
    let mut published_any = false;
    tracker.pending.retain(|&id, &mut extract_gen| {
        if is_prepared(id) {
            let _ = tx.send((id, extract_gen));
            published_any = true;
            false
        } else {
            true
        }
    });
    if published_any {
        hiraku_storage::notify_runtime();
    }
}

pub(crate) fn promote(
    mut commands: Commands,
    assets: Res<Assets<Image>>,
    server: Res<AssetServer>,
    mut uploads: Option<ResMut<UploadedImages>>,
    mut materials: Option<ResMut<Assets<UiQuadMaterial>>>,
    shaders: Option<Res<Assets<Shader>>>,
    focus: Option<Res<crate::scene::focus::Selection>>,
    mut pending: Query<(
        Entity,
        &mut PendingImages,
        Option<&mut ImageNode>,
        Option<&mut crate::ui::UiImageContentFit>,
        Option<&MaterialNode<UiQuadMaterial>>,
        Option<&UiShaderSource>,
        Option<&mut ScreenUiToggle>,
        Option<&mut ScreenUiImageButton>,
        Option<&PickingInteraction>,
    )>,
    mut redraw: crate::redraw::Redraw,
) {
    if uploads.as_ref().is_some_and(|u| u.has_pending_receipts())
        && let Some(uploads) = uploads.as_deref_mut()
    {
        uploads.drain_receipts();
    }
    if pending.is_empty() {
        return;
    }
    let uploads = uploads.as_deref();
    let now = bevy::platform::time::Instant::now();
    // Headless consumers have no render world: decoding is their last stage.
    let ready = |id: AssetId<Image>| {
        uploads.map_or_else(|| assets.contains(id), |u| u.is_uploaded(id))
    };
    let failed = |id: AssetId<Image>| {
        if matches!(server.get_load_state(id), Some(LoadState::Failed(_))) {
            return true;
        }
        assets.get(id).is_some_and(|img| {
            img.asset_usage
                .contains(bevy::asset::RenderAssetUsages::RENDER_WORLD)
                && uploads.is_some_and(|u| u.upload_status_at(id, now) == GpuUploadStatus::TimedOut)
        })
    };
    for (
        entity,
        mut work,
        mut image,
        mut content_fit,
        material,
        shader,
        mut toggle,
        mut button,
        interaction,
    ) in &mut pending
    {
        for (index, slot) in work.0.iter_mut().enumerate() {
            let Some(target) = slot else {
                continue;
            };
            let shader_ready = shader.is_none_or(|source| {
                shaders
                    .as_ref()
                    .is_some_and(|shaders| shaders.contains(&source.shader))
                    && source
                        .textures
                        .iter()
                        .all(|texture| ready(texture.id()))
            });
            if !ready(target.handle.id()) || !shader_ready {
                // Retain the placeholder on failure. Keep the runner awake until even
                // a cold placeholder is renderable (or has failed independently).
                let target_id = target.handle.id();
                let fallback_id = target.fallback;
                let unusable = failed(target_id)
                    || shader.is_some_and(|source| {
                        matches!(
                            server.get_load_state(source.shader.id()),
                            Some(LoadState::Failed(_))
                        ) || source
                            .textures
                            .iter()
                            .any(|texture| failed(texture.id()))
                    });
                if unusable && (ready(fallback_id) || failed(fallback_id)) {
                    if shader.is_some() {
                        commands.entity(entity).try_remove::<UiShaderSource>();
                    }
                    *slot = None;
                    redraw.request();
                }
                continue;
            }
            let Some(target) = slot.take() else {
                continue;
            };
            if let Some(button) = button.as_deref_mut() {
                match index {
                    0 => {
                        button.normal_texture = target.handle.clone();
                        button.normal_rect = target.rect;
                    }
                    1 => {
                        button.hovered_texture = Some(target.handle.clone());
                        button.hovered_rect = target.rect;
                    }
                    _ => {
                        button.pressed_texture = Some(target.handle.clone());
                        button.pressed_rect = target.rect;
                    }
                }
                let interaction = crate::scene::focus::interaction(
                    focus.as_deref(),
                    entity,
                    interaction.copied().unwrap_or_default(),
                );
                if super::image_button_art_state(button, interaction) != index {
                    continue;
                }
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
                if toggle.checked != checked {
                    continue;
                }
            }
            if let Some(fit) = content_fit.as_deref_mut() {
                fit.source_rect = target.rect;
                // R2-P1-2: Only normal artwork (slot 0) owns intrinsic button measurement.
                if button.is_none() || index == 0 {
                    fit.measured_size = None;
                }
            }
            if let Some(image) = image.as_deref_mut() {
                image.image = target.handle;
                image.rect = target.rect;
            } else if let Some(mut material) =
                material.and_then(|node| materials.as_mut()?.get_mut(&node.0))
            {
                // The timeline may already have ended. Bind the authored shader
                // at the current sample without restarting its clock or geometry.
                if let Some(source) = shader {
                    material.shader = Some(source.shader.clone());
                    material.blend = source.blend;
                    material.alpha_blend = source.alpha_blend;
                    material.parameters = crate::render::ui_quad::shader_parameters(
                        &source.keys,
                        material.clock.x as f64,
                    );
                    material.custom_uniform = source.custom_uniform.clone();
                }
                let aux =
                    |i| shader.and_then(|s| s.textures.get(i)).unwrap_or(&target.handle).clone();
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
    nodes: Query<(&Node, Option<&ChildOf>)>,
    mut redraw: crate::redraw::Redraw,
) {
    // Do not spin while a modal or an inactive button state hides the artwork.
    // Check after propagation so unhiding a previously sleeping mount arms it again.
    if pending.iter().any(|(mut entity, visible)| {
        if !visible.get() {
            return false;
        }
        while let Ok((node, parent)) = nodes.get(entity) {
            if node.display == Display::None {
                return false;
            }
            let Some(parent) = parent else {
                break;
            };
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

    fn run_extract_track_uploads(app: &mut App, render_world: &mut World) {
        let mut mw = MainWorld::default();
        std::mem::swap(&mut *mw, app.world_mut());
        render_world.insert_resource(mw);
        bevy::ecs::system::RunSystemOnce::run_system_once(&mut *render_world, track_uploads)
            .expect("run ExtractSchedule track_uploads");
        let mut mw = render_world.remove_resource::<MainWorld>().unwrap();
        std::mem::swap(&mut *mw, app.world_mut());
    }

    #[test]
    fn deferred_mount_excludes_both_images_from_the_screen_gate() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>();
        let server = app.world().resource::<AssetServer>();
        let real = ScreenTexture {
            path: "page.png".into(),
            rect: Some([0., 0., 64., 48.]),
        };
        let fallback = ScreenTexture {
            path: "chrome.png".into(),
            rect: Some([64., 0., 16., 16.]),
        };
        let mut gate = Vec::new();
        let (initial, rect, pending) = mount_texture(server, None, &real, Some(&fallback), &mut gate);
        assert!(gate.is_empty());
        assert_eq!(rect, fallback.rect);
        let pending = pending.unwrap();
        assert_eq!(pending.fallback, initial.id());
        assert_eq!(pending.rect, real.rect.map(super::super::texture_rect));
        let (ordinary, rect, pending) = mount_texture(server, None, &real, None, &mut gate);
        assert_eq!(gate, [ordinary]);
        assert_eq!(rect, real.rect);
        assert!(pending.is_none());
    }

    #[test]
    fn finished_quad_promotes_the_atlas_binding_without_restarting_its_shader() {
        let mut app = App::new();
        let (uploads, tx) = UploadedImages::channel();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<Shader>()
            .init_asset::<UiQuadMaterial>()
            .insert_resource(uploads)
            .add_systems(Update, promote);
        let [fallback, real, auxiliary] = std::array::from_fn(|_| {
            app.world_mut()
                .resource_mut::<Assets<Image>>()
                .add(Image::default())
        });
        let shader = app.world_mut().resource_mut::<Assets<Shader>>().add(
            Shader::from_wgsl("@compute @workgroup_size(1) fn main() {}", "test.wgsl"),
        );
        let material = app
            .world_mut()
            .resource_mut::<Assets<UiQuadMaterial>>()
            .add(UiQuadMaterial {
                image: fallback.clone(),
                image_pixel_rect: None,
                image_uv_rect: Vec4::ONE,
                texture1: fallback.clone(),
                texture2: fallback.clone(),
                texture3: fallback.clone(),
                sampling: UVec4::ZERO,
                color: LinearRgba::WHITE,
                uv_u: Vec4::X,
                uv_v: Vec4::Y,
                parameters: Vec4::ZERO,
                clock: Vec4::X,
                pointer: Vec4::new(0.3, 0.7, 1.0, 1.0),
                custom_uniform: None,
                shader: None,
                blend: default(),
                alpha_blend: default(),
            });
        let rect = Some(Rect::from_corners(Vec2::splat(4.), Vec2::splat(8.)));
        let entity = app
            .world_mut()
            .spawn((
                MaterialNode(material.clone()),
                UiShaderSource {
                    shader: shader.clone(),
                    textures: vec![auxiliary.clone()],
                    keys: vec![crate::ui::UiShaderKeyframe::At(0., 1., 2., 3., 4.)],
                    blend: crate::ui::UiShaderBlend::Multiply,
                    alpha_blend: default(),
                    custom_uniform: None,
                },
                PendingImages([
                    Some(Target {
                        handle: real.clone(),
                        rect,
                        fallback: fallback.id(),
                    }),
                    None,
                    None,
                ]),
            ))
            .id();
        tx.send((real.id(), 1)).unwrap();
        app.update();
        assert_eq!(
            app.world()
                .resource::<Assets<UiQuadMaterial>>()
                .get(&material)
                .unwrap()
                .image,
            fallback
        );
        tx.send((auxiliary.id(), 2)).unwrap();
        app.update();
        let m = app
            .world()
            .resource::<Assets<UiQuadMaterial>>()
            .get(&material)
            .unwrap();
        assert_eq!(
            (
                &m.image,
                m.image_pixel_rect,
                &m.texture1,
                &m.texture2,
                &m.texture3
            ),
            (&real, rect, &auxiliary, &real, &real)
        );
        assert_eq!(m.shader.as_ref(), Some(&shader));
        assert_eq!(m.parameters, Vec4::new(1., 2., 3., 4.));
        assert_eq!(m.clock, Vec4::X);
        assert_eq!(m.pointer, Vec4::new(0.3, 0.7, 1.0, 1.0));
        assert!(app.world().get::<PendingImages>(entity).is_none());
    }

    #[test]
    fn warm_and_late_uploads_replace_only_their_mounted_image() {
        let mut app = App::new();
        let (uploads, tx) = UploadedImages::channel();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .insert_resource(uploads)
            .add_systems(Update, promote);
        let [fallback, old, current, cached] = std::array::from_fn(|_| {
            app.world_mut()
                .resource_mut::<Assets<Image>>()
                .add(Image::default())
        });
        let rect = Some(Rect::from_corners(Vec2::splat(8.), Vec2::splat(16.)));
        let mount = |world: &mut World, handle: &Handle<Image>| {
            world
                .spawn((
                    ImageNode::new(fallback.clone()),
                    PendingImages([
                        Some(Target {
                            handle: handle.clone(),
                            rect,
                            fallback: fallback.id(),
                        }),
                        None,
                        None,
                    ]),
                ))
                .id()
        };
        app.world_mut()
            .resource_mut::<UploadedImages>()
            .state
            .insert(cached.id());
        let warm = mount(app.world_mut(), &cached);
        let first_page = mount(app.world_mut(), &old);
        app.update();
        assert_eq!(app.world().get::<ImageNode>(warm).unwrap().image, cached);
        assert!(app.world().get::<PendingImages>(warm).is_none());
        assert_eq!(
            app.world().get::<ImageNode>(first_page).unwrap().image,
            fallback
        );
        app.world_mut().despawn(first_page);
        let second_page = mount(app.world_mut(), &current);
        tx.send((old.id(), 1)).unwrap();
        app.update();
        assert_eq!(
            app.world().get::<ImageNode>(second_page).unwrap().image,
            fallback
        );
        tx.send((current.id(), 2)).unwrap();
        app.update();
        let artwork = app.world().get::<ImageNode>(second_page).unwrap();
        assert_eq!((artwork.image.id(), artwork.rect), (current.id(), rect));
        assert!(app.world().get::<PendingImages>(second_page).is_none());
    }

    #[test]
    fn asset_modified_invalidates_uploaded_receipt_until_reextracted_and_reuploaded() {
        let mut app = App::new();
        let (uploads, tx) = UploadedImages::channel();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .init_resource::<ImageEventCursor>()
            .insert_resource(uploads)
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
        //      prepare_assets defers upload, then flips `is_uploaded == true` once prepared
        //      and drained on the next MainWorld tick.
        //    - Modified without extraction (e.g. non-RENDER_WORLD) invalidates without queuing.
        let mut render_world = World::new();
        app.world()
            .resource::<UploadedImages>()
            .mark_uploaded_for_test(hot.id());
        let mut extracted = ExtractedAssets::<GpuImage>::default();
        extracted.modified.insert(hot.id());
        render_world.insert_resource(RenderUploadTracker::new(tx));
        render_world.insert_resource(extracted);
        run_extract_track_uploads(&mut app, &mut render_world);
        assert!(!app.world().resource::<UploadedImages>().is_uploaded(hot.id()));
        assert!(render_world.resource::<RenderUploadTracker>().pending.is_empty());

        app.world()
            .resource::<UploadedImages>()
            .mark_uploaded_for_test(hot.id());
        {
            let mut changes = render_world.resource_mut::<ExtractedAssets<GpuImage>>();
            changes.modified.insert(hot.id());
            changes.added.insert(hot.id());
            changes.extracted.push((hot.id(), Image::default()));
        }
        run_extract_track_uploads(&mut app, &mut render_world);
        assert!(
            !app.world().resource::<UploadedImages>().is_uploaded(hot.id()),
            "extraction of modified image must clear stale receipt before prepare_assets runs"
        );
        assert!(
            render_world
                .resource::<RenderUploadTracker>()
                .pending
                .contains_key(&hot.id())
        );

        // Deferred by upload byte budget -> still not uploaded.
        {
            let mut tracker = render_world.resource_mut::<RenderUploadTracker>();
            publish_uploaded_ids(&mut tracker, |_| false);
        }
        app.update();
        assert!(!app.world().resource::<UploadedImages>().is_uploaded(hot.id()));
        assert_eq!(app.world().get::<ImageNode>(mounted).unwrap().image, fallback);

        // GPU prepare finishes -> receipt is sent over lock-free channel and drained in PreUpdate,
        // promoting the target on the very next MainWorld tick without an extra probe frame!
        {
            let mut tracker = render_world.resource_mut::<RenderUploadTracker>();
            publish_uploaded_ids(&mut tracker, |id| id == hot.id());
        }
        assert!(app.world().resource::<UploadedImages>().has_pending_receipts());
        app.update();
        assert!(app.world().resource::<UploadedImages>().is_uploaded(hot.id()));
        assert_eq!(app.world().get::<ImageNode>(mounted).unwrap().image, hot);
        assert!(app.world().get::<PendingImages>(mounted).is_none());
    }

    #[test]
    fn upload_published_between_post_update_and_next_pre_update_stays_ready() {
        let mut app = App::new();
        let (uploads, tx) = UploadedImages::channel();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<Shader>()
            .init_resource::<ImageEventCursor>()
            .insert_resource(uploads)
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
        assert!(app.world().resource::<UploadedImages>().is_uploaded(hot.id()));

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
            !app.world().resource::<UploadedImages>().is_uploaded(hot.id()),
            "Frame N PostUpdate must invalidate old GPU upload receipt"
        );

        // End of Frame N (between Frame N PostUpdate and Frame N+1 PreUpdate!):
        // RenderApp extracts and publishes the freshly uploaded GpuImage receipt while
        // MainWorld's `Messages<AssetEvent<Image>>` still retains Frame N's `Modified` event.
        let mut render_world = World::new();
        let mut extracted = ExtractedAssets::<GpuImage>::default();
        extracted.modified.insert(hot.id());
        extracted.extracted.push((hot.id(), Image::default()));
        render_world.insert_resource(RenderUploadTracker::new(tx));
        render_world.insert_resource(extracted);
        run_extract_track_uploads(&mut app, &mut render_world);
        {
            let mut tracker = render_world.resource_mut::<RenderUploadTracker>();
            publish_uploaded_ids(&mut tracker, |id| id == hot.id());
        }

        // Frame N+1: `PreUpdate::invalidate_modified_uploads` drains the channel receipt FIRST and
        // shares `ImageEventCursor` with `PostUpdate`, so it MUST NOT re-invalidate the fresh receipt!
        app.update();
        assert!(
            app.world().resource::<UploadedImages>().is_uploaded(hot.id()),
            "Frame N+1 PreUpdate must drain and retain a receipt published at end of Frame N"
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
        run_extract_track_uploads(&mut app, &mut render_world);
        app.world_mut()
            .resource_mut::<UploadedImages>()
            .invalidate_many([hot.id()]);
        {
            let mut tracker = render_world.resource_mut::<RenderUploadTracker>();
            publish_uploaded_ids(&mut tracker, |id| id == hot.id());
        }
        app.world_mut()
            .resource_mut::<UploadedImages>()
            .drain_receipts();
        assert!(
            !app.world().resource::<UploadedImages>().is_uploaded(hot.id()),
            "stale extraction generation must not mark a newer modification as uploaded"
        );
    }

    #[test]
    fn headless_install_promotes_cpu_decoded_images_without_render_app() {
        // Headless `install(&mut app)` without `RenderApp`: initializes `ImageEventCursor`,
        // omits `UploadedImages` (`None`), and promotes CPU-resident targets immediately.
        let mut headless = App::new();
        headless
            .add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .init_resource::<Time<crate::scene::clock::SceneClock>>()
            .add_systems(Update, promote);
        install(&mut headless);
        assert!(headless.world().contains_resource::<ImageEventCursor>());
        assert!(!headless.world().contains_resource::<UploadedImages>());
        let [fallback, real] = std::array::from_fn(|_| {
            headless
                .world_mut()
                .resource_mut::<Assets<Image>>()
                .add(Image::default())
        });
        let entity = headless
            .world_mut()
            .spawn((
                ImageNode::new(fallback.clone()),
                PendingImages([
                    Some(Target {
                        handle: real.clone(),
                        rect: None,
                        fallback: fallback.id(),
                    }),
                    None,
                    None,
                ]),
            ))
            .id();
        headless.update();
        assert_eq!(
            headless.world().get::<ImageNode>(entity).unwrap().image,
            real
        );
        assert!(headless.world().get::<PendingImages>(entity).is_none());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn lock_free_receipt_publication_wakes_reactive_runtime_only_when_uploaded() {
        const CHILD: &str = "HIRAKU_DEFERRED_IMAGE_WAKER_CHILD";
        let exact = "scene::screen_ui::deferred_image::tests::lock_free_receipt_publication_wakes_reactive_runtime_only_when_uploaded";
        if std::env::var(CHILD).ok().as_deref() != Some("1") {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", exact, "--nocapture", "--test-threads=1"])
                .env(CHILD, "1")
                .status()
                .expect("isolated waker test process");
            assert!(status.success(), "isolated waker test failed");
            return;
        }

        let mut images = Assets::<Image>::default();
        let real = images.add(Image::default());
        let (mut uploads, tx) = UploadedImages::channel();
        let extract_gen = uploads.begin_extract(real.id());
        let mut tracker = RenderUploadTracker::new(tx);
        tracker.pending.insert(real.id(), extract_gen);

        let woke = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let woke_clone = woke.clone();
        hiraku_storage::set_runtime_waker(Some(std::sync::Arc::new(move || {
            woke_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        })));
        let baseline = woke.load(std::sync::atomic::Ordering::SeqCst);
        publish_uploaded_ids(&mut tracker, |_| false);
        assert_eq!(woke.load(std::sync::atomic::Ordering::SeqCst), baseline);
        assert!(!uploads.has_pending_receipts());

        publish_uploaded_ids(&mut tracker, |id| id == real.id());
        hiraku_storage::set_runtime_waker(None);
        assert_eq!(
            woke.load(std::sync::atomic::Ordering::SeqCst),
            baseline + 1
        );
        assert!(uploads.has_pending_receipts());
        assert!(uploads.drain_receipts());
        assert!(uploads.is_uploaded(real.id()));
    }

    #[test]
    fn unextracted_cpu_resident_image_times_out_cleanly_in_overlay_readiness() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<Shader>()
            .init_resource::<UploadedImages>();

        app.world_mut()
            .resource_mut::<UploadedImages>()
            .set_upload_timeout_for_test(std::time::Duration::from_millis(20));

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
