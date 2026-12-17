//! A placeholder is one image binding, not a layer underneath the final artwork.
//! The pending handle belongs to this entity; a retired page cannot update its successor.
use crate::render::ui_quad::{UiQuadMaterial, UiShaderSource};
use crate::scene::{PickingInteraction, ScreenUiImageButton, ScreenUiToggle, save_preview::load_image};
use crate::ui::ScreenTexture;
use bevy::{
    asset::LoadState, platform::collections::HashSet, prelude::*,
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

/// IDs only, never owning a GPU texture. A decoded image can still be waiting for
/// Bevy's upload byte budget. Remember completed uploads so a hot mount can bind
/// its final image before its first render, including transparent atlas regions.
#[derive(Resource, Clone, Default)]
pub(crate) struct UploadedImages(Arc<Mutex<HashSet<AssetId<Image>>>>);

impl UploadedImages {
    pub(crate) fn is_uploaded(&self, id: AssetId<Image>) -> bool {
        self.0
            .try_lock()
            .is_ok_and(|uploaded| uploaded.contains(&id))
    }

    #[cfg(test)]
    pub(crate) fn mark_uploaded_for_test(&self, id: AssetId<Image>) {
        self.0.lock().unwrap().insert(id);
    }
}

#[derive(Resource, Default)]
struct UploadQueue(HashSet<AssetId<Image>>);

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
    app.add_systems(PostUpdate, wake_visible_loads
        .after(bevy::camera::visibility::VisibilitySystems::VisibilityPropagate)
        .in_set(crate::HirakuRuntimeSystems)
        .run_if(crate::scene::clock::foreground));
}

fn track_uploads(changes: Res<ExtractedAssets<GpuImage>>, mut queue: ResMut<UploadQueue>, uploads: Res<UploadedImages>) {
    if changes.added.is_empty() && changes.removed.is_empty() { return; }
    let mut uploaded = uploads.0.lock().expect("GPU upload receipts");
    for id in &changes.removed {
        queue.0.remove(id);
        uploaded.remove(id);
    }
    for id in &changes.added {
        uploaded.remove(id);
        queue.0.insert(*id);
    }
}

// Publish on the frame that prepared the texture, even if the runner sleeps
// immediately afterwards. A later mount need not render a probe frame first.
fn publish_uploads(gpu: Res<RenderAssets<GpuImage>>, mut queue: ResMut<UploadQueue>, uploads: Res<UploadedImages>) {
    if queue.0.is_empty() { return; }
    let mut uploaded = uploads.0.lock().expect("GPU upload receipts");
    queue.0.retain(|id| {
        if gpu.get(*id).is_some() { uploaded.insert(*id); false } else { true }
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
    let Ok(uploaded) = uploads.as_ref().map(|uploads| uploads.0.try_lock()).transpose() else {
        return; // Never wait for the render thread on a page turn.
    };
    // Headless consumers have no render world: decoding is their last stage.
    let ready = |id| uploaded.as_ref().map_or_else(|| assets.contains(id), |uploaded| uploaded.contains(&id));
    let failed = |id| matches!(server.get_load_state(id), Some(LoadState::Failed(_)));
    for (entity, mut work, mut image, material, shader, mut toggle, mut button, interaction) in &mut pending {
        for (index, slot) in work.0.iter_mut().enumerate() {
            let Some(target) = slot else { continue; };
            let shader_ready = shader.is_none_or(|source| {
                shaders.as_ref().is_some_and(|shaders| shaders.contains(&source.shader))
                    && source.textures.iter().all(|texture| ready(texture.id()))
            });
            if !ready(target.handle.id()) || !shader_ready {
                // Retain the placeholder on failure. Keep the runner awake until even
                // a cold placeholder is renderable (or has failed independently).
                let unusable = failed(target.handle.id()) || shader.is_some_and(|source| {
                    matches!(server.get_load_state(source.shader.id()), Some(LoadState::Failed(_)))
                        || source.textures.iter().any(|texture| failed(texture.id()))
                });
                if unusable && (ready(target.fallback) || failed(target.fallback)) {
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
}
