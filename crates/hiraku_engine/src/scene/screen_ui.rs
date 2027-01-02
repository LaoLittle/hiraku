pub(crate) mod deferred_image;
mod materialization;
pub(crate) use materialization::{
    build_screen_ui_children, collect_blocking_screen_assets, screen_root_node, UiSafeAreaTarget,
};
#[cfg(test)]
pub(crate) use materialization::apply_screen_layout;
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) use materialization::spawn_screen_node_entity;
mod bindings;
pub(crate) use bindings::{update_builtin_ui_models, update_ui_text_bindings, UiReactiveGeometry, update_ui_geometry, update_ui_reactive_bindings, refresh_local_binding};
use crate::scene::{AudioCatalog, AudioSource, BTreeMap, CharacterCommand, DialogueCommand, OverlayUiState, PickingInteraction, PointerButton, RuntimeCommand, SCREEN_ACTIVE_Z, SCREEN_MODAL_ACTIVE_Z, SCREEN_MODAL_PENDING_Z, SCREEN_MODAL_STALE_Z, SCREEN_MODAL_STRIDE, SCREEN_OVERLAY_ORDER_MAX, SCREEN_OVERLAY_ORDER_MIN, ScreenLayout, ScreenSpec, ScreenUiButton, ScreenUiButtonText, ScreenUiImageButton, ScreenUiNode, ScreenUiRoot, ScreenUiScrollable, ScreenUiState, ScreenUiToggle, ScriptCommand, ScriptResponse, ScriptResponseMessage, ScriptRuntimeState, SfxChannel, StaleScreenRoot, TermCatalog, TextureCatalog, UiAnimationPlayer, UiFonts, UiModels, UiStyle, UserSettings, Volume, apply_volume_setting, warn};
#[cfg(test)]
use crate::scene::ScriptRequestId;
use bevy::prelude::*;
use crate::ui::UiEffect;
use bevy::{
    input::mouse::MouseScrollUnit,
    ui::{VisualBox, widget::NodeImageMode},
    ui_widgets::Button,
};
use std::time::Duration;

pub(crate) mod printer_visibility;

mod recomposition;
pub(crate) use recomposition::RecompositionJobs;

#[derive(Clone, Debug, Message)]
pub(crate) struct UiEffectMessage(pub(crate) UiEffect, pub(crate) Option<Entity>);

/// Looping UI audio cannot outlive the screen that started it.
#[derive(Component)]
pub(crate) struct UiSoundOwner(Entity);

pub(crate) fn cleanup_ui_sounds(
    roots: Query<(), With<ScreenUiRoot>>,
    sounds: Query<(Entity, &UiSoundOwner)>,
    mut commands: Commands,
) {
    for (sound, owner) in &sounds {
        if !roots.contains(owner.0) {
            commands.entity(sound).try_despawn();
        }
    }
}

#[derive(Component)]
pub(crate) struct OverlayLifetime(pub(crate) Timer);

#[derive(Component)]
pub(crate) struct OverlayOperationOwner(pub(crate) crate::script::story::ScriptRequestId);

#[derive(Component)]
pub(crate) struct OverlayOperationWait {
    pub(crate) root: Option<Entity>,
    pub(crate) done: crate::script::story::ScriptRequestId,
    pub(crate) until_removed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AssetReadiness {
    Ready,
    Pending,
    Failed(String),
}

#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct OverlayReadiness<'w, 's> {
    server: Option<Res<'w, AssetServer>>,
    images: Option<Res<'w, Assets<Image>>>,
    uploads: Option<Res<'w, deferred_image::UploadedImages>>,
    shaders: Option<Res<'w, Assets<Shader>>>,
    roots: Query<'w, 's, (
        Option<&'static crate::render::ui_quad::UiImageAssets>,
        Option<&'static crate::render::ui_quad::UiShaderAssets>,
        Option<&'static super::ui_tracks::UiTrackAssets>,
    ), With<ScreenUiRoot>>,
}
impl OverlayReadiness<'_, '_> {
    #[allow(dead_code)]
    pub(crate) fn images_ready(&self, handles: &[Handle<Image>]) -> bool {
        !matches!(self.images_readiness(handles), AssetReadiness::Pending)
    }

    #[allow(dead_code)]
    pub(crate) fn ready(&self, root: Entity) -> bool {
        !matches!(self.root_readiness(root), AssetReadiness::Pending)
    }

    /// Aggregate policy: `Pending` while any non-terminal image is still loading or
    /// uploading, even if a sibling already failed; failures are reported only once
    /// every dependency has settled.
    pub(crate) fn images_aggregate_readiness(&self, handles: &[Handle<Image>]) -> AssetReadiness {
        if handles.is_empty() {
            return AssetReadiness::Ready;
        }
        let Some(images) = self.images.as_deref() else {
            return AssetReadiness::Pending;
        };
        let mut first_error: Option<String> = None;
        let mut any_pending = false;
        for handle in handles {
            match image_readiness_for_screen(images, self.uploads.as_deref(), handle) {
                AssetReadiness::Ready => {}
                AssetReadiness::Failed(error) => {
                    first_error.get_or_insert(error);
                }
                AssetReadiness::Pending => {
                    if !images.contains(handle)
                        && let Some(bevy::asset::LoadState::Failed(error)) = self
                            .server
                            .as_deref()
                            .and_then(|server| server.get_load_state(handle.id()))
                    {
                        first_error.get_or_insert_with(|| {
                            format!(
                                "failed to load {}: {error}",
                                handle.path().map_or_else(
                                    || format!("{:?}", handle.id()),
                                    ToString::to_string
                                )
                            )
                        });
                    } else {
                        any_pending = true;
                    }
                }
            }
        }
        if any_pending {
            AssetReadiness::Pending
        } else if let Some(error) = first_error {
            AssetReadiness::Failed(error)
        } else {
            AssetReadiness::Ready
        }
    }

    pub(crate) fn images_readiness(&self, handles: &[Handle<Image>]) -> AssetReadiness {
        if handles.is_empty() {
            return AssetReadiness::Ready;
        }
        let Some(images) = self.images.as_deref() else {
            return AssetReadiness::Pending;
        };
        let mut all_ready = true;
        for handle in handles {
            match image_readiness_for_screen(images, self.uploads.as_deref(), handle) {
                AssetReadiness::Ready => continue,
                failed @ AssetReadiness::Failed(_) => return failed,
                AssetReadiness::Pending => {}
            }
            if !images.contains(handle)
                && let Some(bevy::asset::LoadState::Failed(error)) = self
                    .server
                    .as_deref()
                    .and_then(|server| server.get_load_state(handle.id()))
            {
                return AssetReadiness::Failed(format!(
                    "failed to load {}: {error}",
                    handle
                        .path()
                        .map_or_else(|| format!("{:?}", handle.id()), ToString::to_string)
                ));
            }
            all_ready = false;
        }
        if all_ready {
            AssetReadiness::Ready
        } else {
            AssetReadiness::Pending
        }
    }

    pub(crate) fn root_readiness(&self, root: Entity) -> AssetReadiness {
        let Ok((images, shaders, tracks)) = self.roots.get(root) else {
            return AssetReadiness::Pending;
        };
        let mut pending = false;
        if let Some(deps) = images {
            match self.images_readiness(&deps.0) {
                AssetReadiness::Ready => {}
                AssetReadiness::Pending => pending = true,
                failed @ AssetReadiness::Failed(_) => return failed,
            }
        }
        if let Some(deps) = shaders {
            for handle in &deps.0 {
                if self
                    .shaders
                    .as_deref()
                    .is_some_and(|assets| assets.contains(handle))
                {
                    continue;
                }
                if let Some(bevy::asset::LoadState::Failed(error)) = self
                    .server
                    .as_deref()
                    .and_then(|server| server.get_load_state(handle.id()))
                {
                    return AssetReadiness::Failed(format!(
                        "failed to load {}: {error}",
                        handle
                            .path()
                            .map_or_else(|| format!("{:?}", handle.id()), ToString::to_string)
                    ));
                }
                pending = true;
            }
        }
        if tracks.is_some_and(|deps| deps.pending != 0) {
            pending = true;
        }
        if pending {
            AssetReadiness::Pending
        } else {
            AssetReadiness::Ready
        }
    }
}

pub(crate) fn expire_overlays(
    mut commands: Commands,
    time: crate::scene::playback::StoryTime,
    mut redraw: crate::redraw::Redraw,
    mut overlays: ResMut<OverlayUiState>,
    mut timers: Query<(Entity, &mut OverlayLifetime)>,
    waits: Query<(Entity, &OverlayOperationWait)>,
    roots: Query<(), With<ScreenUiRoot>>,
    fades: Query<&super::ui_visuals::ScreenFade>,
    readiness: OverlayReadiness,
    mut responses: MessageWriter<ScriptResponseMessage>,
) {
    for (entity, mut lifetime) in &mut timers {
        redraw.request();
        if lifetime.0.tick(time.delta()).is_finished() {
            // Entity identity prevents an older mount expiring its replacement.
            overlays.roots.retain(|_, root| *root != entity);
            commands.entity(entity).try_despawn();
        }
    }
    overlays.retiring.retain(|_, root| roots.contains(*root));
    for (entity, wait) in &waits {
        let removed = wait.root.is_none_or(|root| !roots.contains(root));
        let ready = removed || (!wait.until_removed && wait.root.is_some_and(|root| {
            !matches!(readiness.root_readiness(root), AssetReadiness::Pending)
                && fades.get(root).map_or(true, |fade| fade.entered())
        }));
        if ready {
            responses.write(ScriptResponseMessage { request: wait.done, response: ScriptResponse::Continue });
            commands.entity(entity).try_despawn();
        } else {
            redraw.request();
        }
    }
}

#[derive(Component, Default)]
pub(crate) struct FitText {
    maximum: f32,
    align: f32,
    content: Option<String>,
    width: f32,
    inverse_scale_factor: f32,
}

#[derive(Component)]
pub(crate) struct TextUnderlineImage;

pub(crate) fn update_text_underlines(
    texts: Query<(&bevy::text::TextLayoutInfo, &ComputedNode)>,
    mut lines: Query<(&ChildOf, &mut Node), With<TextUnderlineImage>>,
    mut redraw: crate::redraw::Redraw,
) {
    for (parent, mut node) in &mut lines {
        let Ok((text, computed)) = texts.get(parent.parent()) else {
            continue;
        };
        let width = px(text.size.x * computed.inverse_scale_factor());
        if node.width != width {
            node.width = width;
            redraw.request();
        }
    }
}

fn fitted_font_size(current: f32, maximum: f32, available: f32, measured: f32) -> f32 {
    if available <= 0.0 || measured <= 0.0 {
        return current;
    }
    (current * available / measured).min(maximum).max(0.1)
}

/// Uses shaped glyph bounds, not character counts (which break proportional
/// fonts and localized text). Bevy stores both text bounds and computed node
/// bounds in physical pixels; convert both to authored logical UI coordinates.
pub(crate) fn fit_screen_text(
    mut redraw: crate::redraw::Redraw,
    containers: Query<&ComputedNode>,
    mut texts: Query<(
        &mut FitText,
        &Text,
        Option<&super::rich_text::RichTextSource>,
        &ComputedNode,
        &bevy::text::TextLayoutInfo,
        &mut TextFont,
        &mut Visibility,
        &mut Node,
        Option<&ChildOf>,
    )>,
) {
    for (mut fit, text, rich, node, measured, mut font, mut visibility, mut layout, parent) in
        &mut texts
    {
        let bevy::text::FontSize::Px(current) = font.font_size else {
            continue;
        };
        let content = rich.map_or(text.0.as_str(), |rich| rich.source.as_str());
        // The wrapper owns the available space. Centering the text leaf moves
        // its edges across pixel boundaries, so its rounded width can alternate
        // by one pixel even when the wrapper is unchanged.
        let container = parent
            .and_then(|parent| containers.get(parent.parent()).ok())
            .unwrap_or(node);
        let width = container.size().x * container.inverse_scale_factor();
        if width <= 0.0 || measured.size.x <= 0.0 {
            visibility.set_if_neq(Visibility::Hidden);
            if !content.is_empty() {
                redraw.request();
            }
            continue;
        }
        let inv_scale = node.inverse_scale_factor();
        let measured_width = measured.size.x * inv_scale;
        if fit.content.as_deref() != Some(content)
            || (fit.width - width).abs() > 0.01
            || (fit.inverse_scale_factor - inv_scale).abs() > 1e-4
        {
            fit.content = Some(content.to_owned());
            fit.width = width;
            fit.inverse_scale_factor = inv_scale;
            if (current - fit.maximum).abs() > 0.05 {
                // A different label may fit at the full authored size. Measure
                // that size invisibly before deciding whether to shrink again.
                font.font_size = fit.maximum.into();
                visibility.set_if_neq(Visibility::Hidden);
                redraw.request();
                continue;
            }
        }
        // Shaping rounds bounds to pixels. Never grow a fitted label merely
        // to fill a subpixel gap: that can oscillate across adjacent sizes.
        let next = if measured_width > width {
            fitted_font_size(current, fit.maximum, width, measured_width)
        } else {
            current
        };
        if (next - current).abs() > 0.05 {
            visibility.set_if_neq(Visibility::Hidden);
            font.font_size = next.into();
            redraw.request();
        } else {
            // NoWrap shapes against unbounded bounds: Justify cannot align
            // the line in the authored box. Move the absolute text leaf.
            let left = px((width - measured_width).max(0.0) * fit.align);
            if layout.left != left {
                layout.left = left;
                visibility.set_if_neq(Visibility::Hidden);
                redraw.request();
            } else if visibility.set_if_neq(Visibility::Inherited) {
                redraw.request();
            }
        }
    }
}

pub(super) fn clear_screen_ui(commands: &mut Commands, screen_state: &mut ScreenUiState) {
    for (root, _) in screen_state.stack.drain(..) {
        commands.entity(root).try_despawn();
    }
    screen_state.shortcut_blocks.clear();
    clear_current_screen(commands, screen_state);
}

fn clear_current_screen(commands: &mut Commands, screen_state: &mut ScreenUiState) {
    screen_state.interface_hidden = false;
    screen_state.closing_root = None;
    screen_state.waiting = None;
    if let Some(root) = screen_state.active_root.take() {
        commands.entity(root).try_despawn();
    }
    if let Some(root) = screen_state.handoff_root.take() {
        commands.entity(root).try_despawn();
    }
    if let Some(pending) = screen_state.pending_root.take() {
        commands.entity(pending.entity).try_despawn();
        if let Some(previous) = pending.previous {
            commands.entity(previous).try_despawn();
        }
    }
    for stale in screen_state.stale_roots.drain(..) {
        commands.entity(stale.entity).try_despawn();
    }
}

pub(super) fn handoff_screen_ui(commands: &mut Commands, screen_state: &mut ScreenUiState) {
    screen_state.interface_hidden = false;
    screen_state.closing_root = None;
    screen_state.waiting = None;
    if let Some(previous) = screen_state.handoff_root.take() {
        commands.entity(previous).try_despawn();
    }
    if let Some(pending) = screen_state.pending_root.take() {
        commands.entity(pending.entity).try_despawn();
        if let Some(previous) = pending.previous {
            commands.entity(previous).try_despawn();
        }
    }
    for stale in screen_state.stale_roots.drain(..) {
        commands.entity(stale.entity).try_despawn();
    }
    screen_state.handoff_root = screen_state.active_root.take();
}

pub(crate) fn retire_unclaimed_handoff_screen_ui(
    mut commands: Commands,
    mut redraw: crate::redraw::Redraw,
    mut screen_state: ResMut<ScreenUiState>,
    runtime: Res<ScriptRuntimeState>,
    pending_script_commands: Res<super::PendingScriptCommands>,
    responses: Option<Res<Messages<ScriptResponseMessage>>>,
    mut response_cursor: Local<bevy::ecs::message::MessageCursor<ScriptResponseMessage>>,
    picture_waits: Query<(), With<super::picture_ready::PictureReadyWait>>,
) {
    let unread_live_response = responses.as_deref().is_some_and(|messages| {
        let mut any_live = false;
        for message in response_cursor.read(messages) {
            if runtime.owns_request(message.request) {
                any_live = true;
            }
        }
        any_live
    });
    if screen_state.handoff_root.is_none() {
        return;
    }
    if screen_state.active_root.is_some() || screen_state.pending_root.is_some() {
        if let Some(root) = screen_state.handoff_root.take() {
            commands.entity(root).try_despawn();
        }
        return;
    }
    let stage_visual_wait = runtime.composition.active() || !picture_waits.is_empty();
    let story_in_flight = !runtime.is_failed()
        && !runtime.restore_pending
        && runtime.story().is_some_and(|story| {
            unread_live_response
                || !runtime.response_inbox.is_empty()
                || story.has_pending_native_io()
                || (!stage_visual_wait && story.has_pending_async_or_step())
        });
    if pending_script_commands.has_pending_screen_ui() || story_in_flight {
        if !hiraku_storage::has_runtime_waker() {
            redraw.request();
        }
        return;
    }
    if let Some(root) = screen_state.handoff_root.take() {
        commands.entity(root).try_despawn();
    }
}

pub(super) fn close_screen_ui(commands: &mut Commands, screen_state: &mut ScreenUiState) {
    clear_current_screen(commands, screen_state);
    if let Some((root, waiting)) = screen_state.stack.pop() {
        commands.entity(root).try_insert((
            Visibility::Inherited,
            GlobalZIndex(SCREEN_MODAL_ACTIVE_Z + screen_state.stack.len() as i32 * SCREEN_MODAL_STRIDE),
        ));
        screen_state.active_root = Some(root);
        screen_state.waiting = waiting;
    }
}

pub(super) fn clear_overlay_ui(commands: &mut Commands, overlay_state: &mut OverlayUiState) {
    for (_, root) in overlay_state.roots.drain().chain(overlay_state.retiring.drain()) {
        commands.entity(root).try_despawn();
    }
    commands.queue(|world: &mut World| {
        printer_visibility::clear(world);
        let mut query = world.query_filtered::<Entity, With<super::ui_visuals::ClosingOverlay>>();
        let retired: Vec<_> = query.iter(world).collect();
        for root in retired {
            if let Ok(entity) = world.get_entity_mut(root) {
                entity.despawn();
            }
        }
    });
    commands.queue(|world: &mut World| {
        let mut query = world.query_filtered::<Entity, With<OverlayOperationWait>>();
        let waits: Vec<_> = query.iter(world).collect();
        for wait in waits { world.despawn(wait); }
    });
}

fn restore_live_stacked_screen(
    commands: &mut Commands,
    screen_state: &mut ScreenUiState,
    entities: &bevy::ecs::entity::Entities,
) {
    while let Some((root, waiting)) = screen_state.stack.pop() {
        if !entities.contains(root) {
            continue;
        }
        commands.entity(root).try_insert((
            Visibility::Inherited,
            GlobalZIndex(
                SCREEN_MODAL_ACTIVE_Z + screen_state.stack.len() as i32 * SCREEN_MODAL_STRIDE,
            ),
        ));
        screen_state.active_root = Some(root);
        screen_state.waiting = waiting;
        return;
    }
}

pub(crate) fn cleanup_stale_screen_ui(
    mut redraw: crate::redraw::Redraw,
    mut commands: Commands,
    entities: &bevy::ecs::entity::Entities,
    server: Res<AssetServer>,
    compositions: Query<&ScreenComposition>,
    mut runtime: ResMut<ScriptRuntimeState>,
    mut queue: ResMut<super::PendingScriptCommands>,
    images: Res<Assets<Image>>,
    uploads: Option<Res<deferred_image::UploadedImages>>,
    shaders: Option<Res<Assets<Shader>>>,
    shader_dependencies: Query<&crate::render::ui_quad::UiShaderAssets>,
    mut screen_state: ResMut<ScreenUiState>,
    preview: Option<ResMut<super::save_preview::SavePreview>>,
) {
    if screen_state.is_transitioning() || !screen_state.stale_roots.is_empty() {
        redraw.request();
    }
    if let Some(mut preview) = preview
        && preview.capture.is_some()
    {
        redraw.request();
        preview.waiting_frames += 1;
        if preview.waiting_frames < 180 {
            return;
        }
        if let Some(entity) = preview.capture.take() {
            commands.entity(entity).try_despawn();
        }
        warn!("save thumbnail capture timed out; opening UI without a preview");
    }
    // R2-P2-1: Never retain a dead active_root; clear it and recover any owned request.
    if let Some(active) = screen_state.active_root
        && !entities.contains(active)
    {
        screen_state.active_root = None;
        let orphaned_wait = screen_state.waiting.take();
        if let Some(request) = orphaned_wait
            && runtime.owns_request(request)
        {
            super::command_runtime::fail_runtime(
                &mut runtime,
                &mut queue,
                "Active UI root disappeared",
                "active screen root was despawned while awaiting modal completion",
            );
        }
        if screen_state.pending_root.is_none() {
            restore_live_stacked_screen(&mut commands, &mut screen_state, entities);
        }
    }
    let depth_offset = screen_state.stack.len() as i32 * SCREEN_MODAL_STRIDE;
    if let Some(mut pending) = screen_state.pending_root.take() {
        // R2-P2-1: Guard pending root promotion so a dead pending entity is
        // NEVER promoted to `active_root` / `waiting`.
        if !entities.contains(pending.entity) {
            if let Some(previous) = pending.previous
                && entities.contains(previous)
            {
                commands.entity(previous).try_despawn();
            }
            if let Some(request) = pending.done
                && runtime.owns_request(request)
            {
                super::command_runtime::fail_runtime(
                    &mut runtime,
                    &mut queue,
                    "Failed to open UI",
                    "pending screen root was despawned before activation",
                );
            }
            if screen_state.active_root.is_none() {
                restore_live_stacked_screen(&mut commands, &mut screen_state, entities);
            }
        } else {
            let ready = pending_images_ready(&server, &images, uploads.as_deref(), &pending.wait_images).and_then(|images_ready| {
                let Ok(deps) = shader_dependencies.get(pending.entity) else { return Ok(images_ready); };
                pending_assets_ready(&server, shaders.as_deref(), &deps.0).map(|shaders_ready| images_ready && shaders_ready)
            });
            let ready = match ready {
                Ok(ready) => ready,
                Err(error) => {
                    let context = compositions.get(pending.entity).map_or_else(
                        |_| "Failed to open UI".to_owned(),
                        |screen| format!("Failed to open UI `{}`", screen.renderer.path),
                    );
                    let request = pending.done;
                    screen_state.pending_root = Some(pending);
                    close_screen_ui(&mut commands, &mut screen_state);
                    if let Some(request) = request {
                        if runtime.owns_request(request) {
                            super::command_runtime::fail_runtime(&mut runtime, &mut queue, &context, &error);
                        }
                    } else {
                        crate::script::emit_script_diagnostic(&context, &error);
                    }
                    return;
                }
            };
            if ready && pending.ready_frames_remaining == 0 {
                commands.entity(pending.entity).try_insert((
                    Visibility::Inherited,
                    GlobalZIndex(SCREEN_MODAL_ACTIVE_Z + depth_offset),
                ));
                if let Some(previous) = pending.previous
                    && entities.contains(previous)
                {
                    commands
                        .entity(previous)
                        .try_insert(GlobalZIndex(SCREEN_MODAL_STALE_Z + depth_offset));
                    screen_state.stale_roots.push(StaleScreenRoot {
                        entity: previous,
                        frames_remaining: 2,
                        wait_images: Vec::new(),
                    });
                }
                screen_state.active_root = Some(pending.entity);
                screen_state.waiting = pending.done;
            } else {
                if ready {
                    commands.entity(pending.entity).try_insert((
                        Visibility::Inherited,
                        GlobalZIndex(SCREEN_MODAL_PENDING_Z + depth_offset),
                    ));
                    pending.ready_frames_remaining = pending.ready_frames_remaining.saturating_sub(1);
                }
                screen_state.pending_root = Some(pending);
            }
        }
    }

    let mut survivors = Vec::new();
    for mut stale in screen_state.stale_roots.drain(..) {
        if !entities.contains(stale.entity) {
            continue;
        }
        stale.frames_remaining = stale.frames_remaining.saturating_sub(1);
        let images_ready = screen_images_ready(&images, uploads.as_deref(), &stale.wait_images);
        if stale.frames_remaining == 0 && images_ready {
            commands.entity(stale.entity).try_despawn();
        } else {
            survivors.push(stale);
        }
    }
    screen_state.stale_roots = survivors;
}

/// `Assets::contains` alone treats decoder and I/O failures as permanent loading.
fn pending_assets_ready<A: Asset>(
    server: &AssetServer, assets: Option<&Assets<A>>, handles: &[Handle<A>],
) -> Result<bool, String> {
    let mut ready = true;
    for handle in handles {
        if assets.is_some_and(|assets| assets.contains(handle)) { continue; }
        if let Some(bevy::asset::LoadState::Failed(error)) = server.get_load_state(handle.id()) {
            return Err(format!("failed to load {}: {error}", handle.path().map_or_else(
                || format!("{:?}", handle.id()), ToString::to_string,
            )));
        }
        ready = false;
    }
    Ok(ready)
}

fn image_readiness_for_screen(
    images: &Assets<Image>,
    uploads: Option<&deferred_image::UploadedImages>,
    handle: &Handle<Image>,
) -> AssetReadiness {
    let Some(image) = images.get(handle) else {
        return AssetReadiness::Pending;
    };
    if handle.id() == AssetId::default() {
        return AssetReadiness::Ready;
    }
    if image
        .asset_usage
        .contains(bevy::asset::RenderAssetUsages::RENDER_WORLD)
        && let Some(uploads) = uploads
    {
        return match uploads.upload_status(handle.id()) {
            deferred_image::GpuUploadStatus::Uploaded => AssetReadiness::Ready,
            deferred_image::GpuUploadStatus::Pending => AssetReadiness::Pending,
            deferred_image::GpuUploadStatus::TimedOut => AssetReadiness::Failed(format!(
                "timed out waiting for GPU upload of {}",
                handle
                    .path()
                    .map_or_else(|| format!("{:?}", handle.id()), ToString::to_string)
            )),
        };
    }
    AssetReadiness::Ready
}

fn pending_images_ready(
    server: &AssetServer,
    images: &Assets<Image>,
    uploads: Option<&deferred_image::UploadedImages>,
    handles: &[Handle<Image>],
) -> Result<bool, String> {
    let mut ready = true;
    for handle in handles {
        match image_readiness_for_screen(images, uploads, handle) {
            AssetReadiness::Ready => continue,
            AssetReadiness::Failed(error) => return Err(error),
            AssetReadiness::Pending => {}
        }
        if !images.contains(handle)
            && let Some(bevy::asset::LoadState::Failed(error)) = server.get_load_state(handle.id())
        {
            return Err(format!(
                "failed to load {}: {error}",
                handle
                    .path()
                    .map_or_else(|| format!("{:?}", handle.id()), ToString::to_string,)
            ));
        }
        ready = false;
    }
    Ok(ready)
}

pub(super) fn screen_images_ready(
    images: &Assets<Image>,
    uploads: Option<&deferred_image::UploadedImages>,
    handles: &[Handle<Image>],
) -> bool {
    handles.iter().all(|handle| {
        !matches!(
            image_readiness_for_screen(images, uploads, handle),
            AssetReadiness::Pending
        )
    })
}

pub(super) struct SpawnedScreenUi {
    pub(super) root: Entity,
    pub(super) image_handles: Vec<Handle<Image>>,
}

#[derive(Component)]
pub(crate) struct ScreenComposition {
    renderer: std::sync::Arc<crate::script::ui::UiComposition>,
    rendered: BTreeMap<String, hiraku_script::Value>,
}

/// The previous tree is still interactive while its structural replacement is
/// being prepared. Captured text must keep its old reveal position with it.
#[derive(Component)]
pub(crate) struct RetainedProjection;

/// Content systems must never observe the subtree retired by recomposition.
/// Ordering these sets inserts Bevy's deferred-command barrier between them.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum ScreenUiPhase {
    Structure,
    Content,
}

pub(crate) fn configure_screen_ui_phases(app: &mut App) {
    app.configure_sets(
        Update,
        (ScreenUiPhase::Structure, ScreenUiPhase::Content).chain(),
    );
}

#[derive(Component)]
pub(crate) struct UiRetiredContent;

#[derive(Component)]
pub(super) struct UiScrollOrigin(pub(super) crate::ui::UiNodeOrigin);

pub(super) type UiScrollPath = Vec<(Option<crate::ui::UiNodeOrigin>, usize)>;

// Different authored scroll sites never inherit each other's state when a
// branch is inserted/removed. Repeated instances of the same site retain their
// occurrence within the nearest scroll ancestor, independent of wrappers.
fn collect_scroll_nodes(world: &World, roots: &[Entity]) -> BTreeMap<UiScrollPath, Entity> {
    fn visit(
        world: &World, entity: Entity, path: &mut UiScrollPath,
        siblings: &mut BTreeMap<Option<crate::ui::UiNodeOrigin>, usize>,
        output: &mut BTreeMap<UiScrollPath, Entity>,
    ) {
        if world.get::<UiRetiredContent>(entity).is_some() { return; }
        let scroll = world.get::<ScreenUiScrollable>(entity).is_some();
        if scroll {
            let origin = world.get::<UiScrollOrigin>(entity).map(|origin| origin.0);
            let occurrence = siblings.entry(origin).or_default();
            path.push((origin, *occurrence));
            *occurrence += 1;
            output.insert(path.clone(), entity);
        }
        let mut nested = BTreeMap::new();
        if let Some(children) = world.get::<Children>(entity) {
            for child in children.iter() {
                visit(world, child, path, if scroll { &mut nested } else { &mut *siblings }, output);
            }
        }
        if scroll { path.pop(); }
    }
    let mut output = BTreeMap::new();
    let mut path = Vec::new();
    let mut siblings = BTreeMap::new();
    for &root in roots { visit(world, root, &mut path, &mut siblings, &mut output); }
    output
}

fn preserve_scroll_positions(world: &mut World, root: Entity, next: &[Entity]) {
    let previous = world.get::<Children>(root).map(|children| children.iter().collect::<Vec<_>>()).unwrap_or_default();
    let previous = collect_scroll_nodes(world, &previous);
    let next = collect_scroll_nodes(world, next);
    for (key, next) in next {
        let Some(&previous) = previous.get(&key) else {
            continue;
        };
        if world.get::<crate::ui::InitialScrollAnchor>(previous).is_some() {
            continue;
        }
        if let Some(position) = world.get::<ScrollPosition>(previous).cloned() {
            world.entity_mut(next).insert(position).remove::<crate::ui::InitialScrollAnchor>();
        }
    }
}

const MAX_RETAINED_SCREEN_SESSION_IMAGES: usize = 256;

/// Retains strong `Handle<Image>` references across in-place reactive UI
/// recompositions (e.g. multi-tab system/gallery menus) for the lifetime of a
/// mounted `ScreenUiRoot`, preventing `AssetEvent::Unused` eviction and GPU
/// re-upload churn when revisiting tabs, while releasing everything on close.
#[derive(Component, Default)]
pub(crate) struct ScreenSessionImages {
    handles: std::collections::VecDeque<Handle<Image>>,
}

impl ScreenSessionImages {
    pub(crate) fn from_handles(handles: &[Handle<Image>]) -> Self {
        let mut session = Self::default();
        session.retain(handles);
        session
    }

    pub(crate) fn retain(&mut self, incoming: &[Handle<Image>]) {
        for handle in incoming {
            if handle.id() == AssetId::default() {
                continue;
            }
            if let Some(pos) = self.handles.iter().position(|h| h.id() == handle.id()) {
                self.handles.remove(pos);
            }
            self.handles.push_back(handle.clone());
            while self.handles.len() > MAX_RETAINED_SCREEN_SESSION_IMAGES {
                self.handles.pop_front();
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn contains(&self, id: AssetId<Image>) -> bool {
        self.handles.iter().any(|h| h.id() == id)
    }
}

enum RecomposeReadiness {
    Pending,
    Settled {
        errors: Vec<String>,
        failed_images: Vec<AssetId<Image>>,
        failed_shaders: Vec<AssetId<Shader>>,
    },
}

#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct RecomposeAssets<'w> {
    server: Res<'w, AssetServer>,
    images: Option<Res<'w, Assets<Image>>>,
    uploads: Option<ResMut<'w, deferred_image::UploadedImages>>,
    shaders: Option<Res<'w, Assets<Shader>>>,
    preview_cache: Option<ResMut<'w, super::save_preview::SavePreviewCache>>,
}

impl RecomposeAssets<'_> {
    fn drain_upload_receipts(&mut self) {
        if self.uploads.as_ref().is_some_and(|u| u.has_pending_receipts())
            && let Some(uploads) = self.uploads.as_deref_mut()
        {
            uploads.drain_receipts();
        }
    }

    fn has_image_store(&self) -> bool {
        self.images.is_some()
    }

    fn is_terminal_failed_image(&self, handle: &Handle<Image>) -> bool {
        let Some(images) = self.images.as_deref() else {
            return false;
        };
        if matches!(
            image_readiness_for_screen(images, self.uploads.as_deref(), handle),
            AssetReadiness::Failed(_)
        ) {
            return true;
        }
        !images.contains(handle)
            && matches!(
                self.server.get_load_state(handle.id()),
                Some(bevy::asset::LoadState::Failed(_))
            )
    }

    fn recompose_readiness(
        &self,
        wait_images: &[Handle<Image>],
        wait_shaders: &[Handle<Shader>],
    ) -> RecomposeReadiness {
        let mut any_pending = false;
        let mut errors = Vec::new();
        let mut failed_images = Vec::new();
        let mut failed_shaders = Vec::new();
        if let Some(images) = self.images.as_deref() {
            for handle in wait_images {
                match image_readiness_for_screen(images, self.uploads.as_deref(), handle) {
                    AssetReadiness::Ready => {}
                    AssetReadiness::Failed(error) => {
                        errors.push(error);
                        failed_images.push(handle.id());
                    }
                    AssetReadiness::Pending => {
                        if !images.contains(handle)
                            && let Some(bevy::asset::LoadState::Failed(error)) =
                                self.server.get_load_state(handle.id())
                        {
                            errors.push(format!(
                                "failed to load {}: {error}",
                                handle.path().map_or_else(
                                    || format!("{:?}", handle.id()),
                                    ToString::to_string,
                                )
                            ));
                            failed_images.push(handle.id());
                        } else {
                            any_pending = true;
                        }
                    }
                }
            }
        }
        if let Some(shaders) = self.shaders.as_deref() {
            for handle in wait_shaders {
                if shaders.contains(handle) {
                    continue;
                }
                if let Some(bevy::asset::LoadState::Failed(error)) =
                    self.server.get_load_state(handle.id())
                {
                    errors.push(format!(
                        "failed to load {}: {error}",
                        handle
                            .path()
                            .map_or_else(|| format!("{:?}", handle.id()), ToString::to_string)
                    ));
                    failed_shaders.push(handle.id());
                } else {
                    any_pending = true;
                }
            }
        }
        if any_pending {
            RecomposeReadiness::Pending
        } else {
            RecomposeReadiness::Settled {
                errors,
                failed_images,
                failed_shaders,
            }
        }
    }
}

/// Re-evaluate structural branches when local state or an external model changes.
/// Keep the modal root and its waiting request: rebuilding content is not ui.open.
pub(crate) fn recompose_screen_ui(
    mut commands: Commands,
    mut recompose_assets: RecomposeAssets,
    textures: Res<TextureCatalog>,
    terms: Res<TermCatalog>,
    fonts: Res<UiFonts>,
    style: Res<UiStyle>,
    focus: (Res<crate::input::HirakuTextFocus>, Option<Res<super::focus::Selection>>),
    models: Res<UiModels>,
    (interactions, input_controls): (
        Query<(Entity, &PickingInteraction)>,
        Query<&super::widgets::InputControl>,
    ),
    parents: Query<&ChildOf>,
    mut redraw: crate::redraw::Redraw,
    runtime: Option<Res<ScriptRuntimeState>>,
    mut jobs: Local<RecompositionJobs>,
    exit: Option<Res<crate::runtime_control::ExitDrain>>,
    mut screens: Query<(
        Entity,
        Option<&Children>,
        &super::widgets::UiLocalState,
        &mut ScreenComposition,
        Option<&printer_visibility::PrinterUiRoot>,
        Has<RetainedProjection>,
        Option<&mut ScreenSessionImages>,
    )>,
) {
    recompose_assets.drain_upload_receipts();
    if exit.as_ref().is_some_and(|exit| exit.is_pending()) {
        jobs.pending.clear();
        jobs.awaiting_assets.clear();
        return;
    }
    let generation = runtime.as_ref().map(|runtime| runtime.generation());
    jobs.pending.retain(|root, job| screens.contains(*root)
        && job.generation == generation && job.is_current());
    jobs.awaiting_assets.retain(|root, job| screens.contains(*root)
        && job.generation == generation);
    for (root, children, local, mut composition, printer, retained, session_images) in &mut screens {
        // A mounted clock or reveal binding can change every frame while the
        // worker builds a different tab. Only structure invalidates its tree;
        // bindings read the current local state when the tree is installed.
        let structure_changed = |snapshot: &BTreeMap<_, _>| {
            composition.renderer.document.plan.structural_globals.iter()
                .any(|name| snapshot.get(name) != local.0.get(name))
                || local.0.iter()
                    .any(|(name, value)| name.starts_with("__ui_state.") && snapshot.get(name) != Some(value))
        };
        if jobs.pending.get(&root).is_some_and(|job| structure_changed(&job.globals)) {
            jobs.pending.remove(&root);
        }
        let mut _superseded_assets = if jobs
            .awaiting_assets
            .get(&root)
            .is_some_and(|job| structure_changed(&job.globals))
        {
            jobs.awaiting_assets.remove(&root)
        } else {
            None
        };
        // A hidden printer keeps its mounted subtree and widget-owned state.
        // In particular, dialogue.visible must not retire an authored branch
        // merely because the retained root finished hiding.
        if printer.is_some_and(|printer| !printer.presented()) {
            jobs.pending.remove(&root);
            jobs.awaiting_assets.remove(&root);
            continue;
        }
        if jobs.pending.get_mut(&root).is_some_and(|job| job.publish()) {
            // The worker woke this frame to publish its result. Installation
            // happens on the next frame; no worker remains to wake it.
            redraw.request();
            continue;
        }
        // If an external model updated while awaiting texture decode/GPU upload,
        // re-evaluate a fresh ScreenSpec while keeping the in-flight handles alive.
        if jobs.awaiting_assets.get(&root).is_some_and(|awaiting| {
            awaiting
                .screen
                .composition
                .as_ref()
                .expect("rendered screen carries its composition")
                .models_changed(&models)
        }) {
            _superseded_assets = jobs.awaiting_assets.remove(&root);
        }
        if let Some(awaiting) = jobs.awaiting_assets.get(&root)
            && matches!(
                recompose_assets.recompose_readiness(
                    &awaiting.wait_images,
                    &awaiting.wait_shaders,
                ),
                RecomposeReadiness::Pending
            )
        {
            if !retained {
                commands.entity(root).try_insert(RetainedProjection);
            }
            redraw.request();
            continue;
        }
        let pending = jobs.pending.contains_key(&root);
        let awaiting = jobs.awaiting_assets.contains_key(&root);
        let models_changed = composition.renderer.models_changed(&models);
        if !pending && !awaiting && !models_changed && !structure_changed(&composition.rendered) {
            if retained { commands.entity(root).try_remove::<RetainedProjection>(); }
            continue;
        }
        let belongs_to_root = |mut entity: Entity| {
            loop {
                if entity == root {
                    return true;
                }
                let Ok(parent) = parents.get(entity) else {
                    return false;
                };
                entity = parent.parent();
            }
        };
        if !hiraku_storage::has_runtime_waker() { redraw.request(); }
        let has_active_slider_drag = input_controls
            .iter()
            .any(|control| control.root == root && control.drag.is_some());
        // While a slider owns the drag, Bevy picking marks whichever entity the
        // pointer currently hovers (including the root or sibling buttons) as
        // `PickingInteraction::Pressed`. Do not let that hover-while-pressed
        // state block live structural recomposition when dragging outside the
        // slider's own hit area.
        let has_non_slider_press = !has_active_slider_drag
            && interactions.iter().any(|(entity, interaction)| {
                *interaction == PickingInteraction::Pressed && belongs_to_root(entity)
            });
        let structural = structure_changed(&composition.rendered) || pending || awaiting;
        // Never invalidate a text-edit, gamepad-capture, or button-press session.
        // Active slider drags allow structural recomposition (preserving drag
        // ownership onto the replacement slider) while still deferring
        // non-structural model-only rebuilds until release.
        if focus.0.0.is_some_and(belongs_to_root)
            || focus.1.as_deref().and_then(super::focus::Selection::captured).is_some_and(belongs_to_root)
            || has_non_slider_press
            || (has_active_slider_drag && !structural)
        {
            if !retained { commands.entity(root).try_insert(RetainedProjection); }
            continue;
        }
        // Hold preflight strong handles alive across `build_screen_ui_children` and
        // `ScreenSessionImages` retention so weak-cached handles (such as
        // `SavePreviewCache` thumbnails) never drop to refcount 0 between preflight
        // readiness and subtree materialization.
        let mut _preflight_keepalive: Option<(Vec<Handle<Image>>, Vec<Handle<Shader>>)> = None;
        // Terminal failures observed by preflight. Materialization re-requests every
        // asset and Bevy resets `LoadState::Failed` to `Loading` on a new request, so
        // these IDs must be captured before `build_screen_ui_children` runs.
        let mut settled_failed_images: Vec<AssetId<Image>> = Vec::new();
        let mut settled_failed_shaders: Vec<AssetId<Shader>> = Vec::new();
        let mut screen = if let Some(awaiting) = jobs.awaiting_assets.remove(&root) {
            if let RecomposeReadiness::Settled {
                errors,
                failed_images,
                failed_shaders,
            } = recompose_assets
                .recompose_readiness(&awaiting.wait_images, &awaiting.wait_shaders)
            {
                settled_failed_images = failed_images;
                settled_failed_shaders = failed_shaders;
                for error in &errors {
                    crate::script::emit_ui_diagnostic(
                        "UI recomposition asset failed",
                        Some(&composition.renderer.path),
                        error,
                    );
                }
            }
            composition.rendered = std::sync::Arc::unwrap_or_clone(awaiting.globals);
            _preflight_keepalive = Some((awaiting.wait_images, awaiting.wait_shaders));
            awaiting.screen
        } else {
            let (rendered_globals, evaluated_screen) = if let Some(job) = jobs.pending.get_mut(&root)
            {
                let Some(result) = job.take_ready() else { continue; };
                let job = jobs.pending.remove(&root).expect("polled recomposition");
                // A worker can finish after the next dialogue/page was published.
                // Keep the mounted screen instead of installing an obsolete tree
                // for one frame. Local-only changes are guarded above.
                if result.as_ref().is_ok_and(|screen| {
                    screen
                        .composition
                        .as_ref()
                        .expect("rendered screen carries its composition")
                        .models_changed(&models)
                }) {
                    redraw.request();
                    continue;
                }
                match result {
                    Ok(screen) => (std::sync::Arc::unwrap_or_clone(job.globals), screen),
                    Err(error) => {
                        composition.rendered = std::sync::Arc::unwrap_or_clone(job.globals);
                        composition.renderer = job.renderer.failed_render();
                        crate::script::emit_ui_diagnostic(
                            "UI recomposition failed",
                            Some(&composition.renderer.path),
                            &error,
                        );
                        continue;
                    }
                }
            } else {
                let renderer = if models_changed
                    || composition.renderer.pending_profile_revision(&models).is_some()
                {
                    std::sync::Arc::new(composition.renderer.with_models(&models))
                } else {
                    composition.renderer.clone()
                };
                if renderer.requires_io() {
                    let mut cached_screen = None;
                    if renderer.can_try_sync_cached_recompose()
                        && matches!(
                            hiraku_storage::runtime_status(),
                            hiraku_storage::RuntimeStorageStatus::Ready
                                | hiraku_storage::RuntimeStorageStatus::Writing
                        )
                    {
                        match renderer.render_cached(&local.0, &textures, &terms) {
                            Ok(screen) => {
                                cached_screen = Some(screen);
                            }
                            Err(crate::script::ui::UiVmError::Preparing) => {}
                            Err(error) => {
                                composition.rendered = local.0.clone();
                                composition.renderer = renderer.failed_render();
                                error.report_property(&format!(
                                    "UI recomposition failed in `{}`",
                                    composition.renderer.path
                                ));
                                continue;
                            }
                        }
                    }
                    if let Some(screen) = cached_screen {
                        (local.0.clone(), screen)
                    } else {
                        if !retained {
                            commands.entity(root).try_insert(RetainedProjection);
                        }
                        if !crate::storage::storage_ready() {
                            continue;
                        }
                        match recomposition::PendingRecomposition::start(
                            generation,
                            &local.0,
                            renderer.clone(),
                            textures.clone(),
                            terms.clone(),
                        ) {
                            Ok(job) => {
                                jobs.pending.insert(root, job);
                            }
                            Err(error) => {
                                composition.rendered = local.0.clone();
                                composition.renderer = renderer.failed_render();
                                crate::script::emit_ui_diagnostic(
                                    "UI recomposition failed",
                                    Some(&composition.renderer.path),
                                    &error,
                                );
                            }
                        }
                        continue;
                    }
                } else {
                    // A failed input is attempted only once; leave its visible subtree.
                    match renderer.render(&local.0, &textures, &terms) {
                        Ok(screen) => (local.0.clone(), screen),
                        Err(error) => {
                            composition.rendered = local.0.clone();
                            composition.renderer = renderer.failed_render();
                            error.report_property(&format!(
                                "UI recomposition failed in `{}`",
                                composition.renderer.path
                            ));
                            continue;
                        }
                    }
                }
            };
            let has_previous = children.is_some_and(|c| !c.is_empty());
            // Content transitions use the same aggregate readiness policy: previous
            // content stays mounted until every non-terminal dependency (including
            // blocking shaders) settles, instead of failing fast on one missing asset.
            if has_previous && recompose_assets.has_image_store() {
                let (wait_images, wait_shaders) = collect_blocking_screen_assets(
                    &recompose_assets.server,
                    recompose_assets.preview_cache.as_deref_mut(),
                    &evaluated_screen,
                );
                match recompose_assets.recompose_readiness(&wait_images, &wait_shaders) {
                    RecomposeReadiness::Pending => {
                        if !retained {
                            commands.entity(root).try_insert(RetainedProjection);
                        }
                        redraw.request();
                        jobs.awaiting_assets.insert(
                            root,
                            recomposition::AwaitingScreenAssets {
                                generation,
                                globals: std::sync::Arc::new(rendered_globals),
                                screen: evaluated_screen,
                                wait_images,
                                wait_shaders,
                            },
                        );
                        continue;
                    }
                    RecomposeReadiness::Settled {
                        errors,
                        failed_images,
                        failed_shaders,
                    } => {
                        for error in &errors {
                            crate::script::emit_ui_diagnostic(
                                "UI recomposition asset failed",
                                Some(&composition.renderer.path),
                                error,
                            );
                        }
                        settled_failed_images = failed_images;
                        settled_failed_shaders = failed_shaders;
                        _preflight_keepalive = Some((wait_images, wait_shaders));
                    }
                }
            }
            composition.rendered = rendered_globals;
            evaluated_screen
        };
        composition.renderer = screen.composition.take().expect("rendered screen carries its composition");
        if retained { commands.entity(root).try_remove::<RetainedProjection>(); }
        redraw.request();
        // Clear any previous subtree's shader dependencies before materializing
        // the replacement tree so obsolete or failed shaders never accumulate.
        commands
            .entity(root)
            .try_remove::<crate::render::ui_quad::UiShaderAssets>();
        let mut handles = Vec::new();
        let next = build_screen_ui_children(
            &mut commands,
            root,
            &recompose_assets.server,
            recompose_assets.preview_cache.as_deref_mut(),
            &fonts,
            &style,
            &screen,
            &mut handles,
        );
        let mut clock_handles: Vec<Handle<Image>> = Vec::with_capacity(handles.len());
        for handle in &handles {
            if !settled_failed_images.contains(&handle.id())
                && !recompose_assets.is_terminal_failed_image(handle)
                && !clock_handles.iter().any(|h| h.id() == handle.id())
            {
                clock_handles.push(handle.clone());
            }
        }
        let server_for_shaders = recompose_assets.server.clone();
        commands.queue(move |world: &mut World| {
            // Drop terminally failed shaders (captured by preflight, or no usable
            // asset AND a failed load) so they never freeze `UiClock`.
            let failed: Vec<AssetId<Shader>> = world
                .get::<crate::render::ui_quad::UiShaderAssets>(root)
                .map(|deps| {
                    let shaders = world.get_resource::<Assets<Shader>>();
                    deps.0
                        .iter()
                        .filter(|h| {
                            let usable = shaders.is_some_and(|s| s.contains(*h));
                            !usable
                                && (settled_failed_shaders.contains(&h.id())
                                    || matches!(
                                        server_for_shaders.get_load_state(h.id()),
                                        Some(bevy::asset::LoadState::Failed(_))
                                    ))
                        })
                        .map(Handle::id)
                        .collect()
                })
                .unwrap_or_default();
            if failed.is_empty() {
                return;
            }
            let mut remove_empty = false;
            if let Ok(mut root_ent) = world.get_entity_mut(root)
                && let Some(mut deps) =
                    root_ent.get_mut::<crate::render::ui_quad::UiShaderAssets>()
            {
                deps.0.retain(|h| !failed.contains(&h.id()));
                remove_empty = deps.0.is_empty();
            }
            if remove_empty && let Ok(mut root_ent) = world.get_entity_mut(root) {
                root_ent.remove::<crate::render::ui_quad::UiShaderAssets>();
            }
        });
        if let Some(mut session) = session_images {
            session.retain(&clock_handles);
        } else if !clock_handles.is_empty() {
            commands
                .entity(root)
                .try_insert(ScreenSessionImages::from_handles(&clock_handles));
        }
        drop(_preflight_keepalive);
        let next_scroll_roots = next.clone();
        commands.queue(move |world: &mut World| {
            preserve_scroll_positions(world, root, &next_scroll_roots);
            super::focus::remap(world, root, &next_scroll_roots);
            super::widgets::preserve_slider_drags(world, root, &next_scroll_roots);
            super::ui_keyframes::preserve_ui_animations(world, root, &next_scroll_roots);
        });
        let previous: Vec<_> = children
            .into_iter()
            .flat_map(|children| children.iter())
            .collect();
        if !screen.content_fade_duration.is_zero() && !previous.is_empty() {
            let wrapper = commands
                .spawn((
                    screen_root_node(),
                    Pickable::IGNORE,
                    super::ui_visuals::ScreenFade::new(screen.content_fade_duration),
                    super::ui_visuals::ContentTransition {
                        previous: previous.clone(),
                        images: clock_handles.clone(),
                    },
                ))
                .id();
            if let Some(instance_id) = screen.modal_instance_id {
                commands.entity(root).try_insert(ModalInstanceId(instance_id));
            }
            let next_for_attach = next.clone();
            commands.queue(move |world: &mut World| {
                let live_next: Vec<_> = next_for_attach
                    .into_iter()
                    .filter(|&child| world.get_entity(child).is_ok())
                    .collect();
                if world.get_entity(root).is_ok() {
                    if let Ok(mut wrapper_entity) = world.get_entity_mut(wrapper) {
                        wrapper_entity.add_children(&live_next);
                    }
                    if let Ok(mut root_entity) = world.get_entity_mut(root) {
                        root_entity.add_child(wrapper);
                    }
                } else {
                    if let Ok(wrapper_entity) = world.get_entity_mut(wrapper) {
                        wrapper_entity.despawn();
                    }
                    for child in live_next {
                        if let Ok(child_entity) = world.get_entity_mut(child) {
                            child_entity.despawn();
                        }
                    }
                }
            });
            for &child in &previous {
                commands.entity(child).try_insert(UiRetiredContent);
                commands
                    .entity(child)
                    .try_remove::<super::ui_visuals::ContentTransition>();
            }
            commands.queue(move |world: &mut World| {
                let mut pending = previous;
                while let Some(entity) = pending.pop() {
                    if let Some(children) = world.get::<Children>(entity) {
                        pending.extend(children.iter());
                    }
                    if let Ok(mut entity) = world.get_entity_mut(entity) {
                        entity.insert(Pickable::IGNORE);
                        entity.remove::<crate::ui::HoverHandler>();
                    }
                }
            });
        } else {
            for child in previous {
                commands.entity(child).try_despawn();
            }
            let next_for_attach = next.clone();
            commands.queue(move |world: &mut World| {
                let live_next: Vec<_> = next_for_attach
                    .into_iter()
                    .filter(|&child| world.get_entity(child).is_ok())
                    .collect();
                if let Ok(mut root_entity) = world.get_entity_mut(root) {
                    root_entity.add_children(&live_next);
                } else {
                    for child in live_next {
                        if let Ok(child_entity) = world.get_entity_mut(child) {
                            child_entity.despawn();
                        }
                    }
                }
            });
        }
        commands
            .entity(root)
            .try_insert(crate::render::ui_quad::UiImageAssets(clock_handles.clone()));
        if let Some(callback) = &screen.on_advance {
            commands
                .entity(root)
                .try_insert(super::ui_timers::UiAdvance(callback.clone()));
        } else {
            commands
                .entity(root)
                .try_remove::<super::ui_timers::UiAdvance>();
        }
        if let Some(callback) = &screen.on_back {
            commands
                .entity(root)
                .try_insert(super::ui_timers::UiBack(callback.clone()));
        } else {
            commands.entity(root).try_remove::<super::ui_timers::UiBack>();
        }
        crate::input::multi_touch::mount(&mut commands, root, &screen);
        crate::input::shortcut::mount(&mut commands, root, &screen);
        if screen.horizontal_focus { commands.entity(root).try_insert(super::focus::HorizontalFocus); }
        else { commands.entity(root).try_remove::<super::focus::HorizontalFocus>(); }
        if let Some(callback) = &screen.on_update {
            commands.entity(root).try_insert((
                super::ui_timers::UiUpdate(callback.clone()),
                crate::render::ui_quad::UiImageAssets(clock_handles),
            ));
        } else {
            commands.entity(root).try_remove::<super::ui_timers::UiUpdate>();
        }
        commands
            .entity(root)
            .try_insert(super::ui_timers::UiTimersPaused(screen.timers_paused));
        commands
            .entity(root)
            .try_insert(super::clock::ScenePausePolicy(screen.pauses_scene));
        commands.entity(root).try_insert((
            screen_root_node(),
            BackgroundColor(Color::NONE),
            AllowedOverlays(screen.allowed_overlays.clone()),
            OverlayOrder(screen.effective_overlay_order(printer.is_some())),
        ));
    }
}

#[derive(Component)]
pub(crate) struct AllowedOverlays(Vec<String>);

#[derive(Component)]
pub(crate) struct OverlayOrder(pub(crate) i32);

/// Unique modal invocation identity attached to a mounted `ScreenUiRoot`.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ModalInstanceId(pub(crate) u64);

#[derive(Component)]
pub(crate) struct UiButtonContent {
    pub(super) normal: Entity,
    pub(super) hovered: Option<Entity>,
    pub(super) pressed: Option<Entity>,
}

impl UiButtonContent {
    fn selected(&self, interaction: PickingInteraction, enabled: bool, disabled_hover: bool) -> Entity {
        match interaction {
            PickingInteraction::Pressed if enabled => self.pressed.or(self.hovered).unwrap_or(self.normal),
            PickingInteraction::Hovered if enabled || disabled_hover => self.hovered.unwrap_or(self.normal),
            _ => self.normal,
        }
    }
}

/// Retain mounted overlay entities across modal replacements; only overlays
/// whose component the active modal admits are lifted above it and receive input.
/// Retiring/closing overlays are also Z-synchronized so they drop below restored
/// unadmitting modals while fading out (R2-P2-2).
pub(crate) fn sync_allowed_overlays(
    mut state: ResMut<ScreenUiState>,
    overlays: Res<OverlayUiState>,
    policies: Query<&AllowedOverlays>,
    components: Query<&ScreenComposition>,
    closing_overlays: Query<Entity, With<super::ui_visuals::ClosingOverlay>>,
    mut layers: Query<(&mut GlobalZIndex, Option<&OverlayOrder>)>,
    mut nodes: Query<&mut Node>,
) {
    let policy = state.active_root.and_then(|root| policies.get(root).ok());
    let mut allowed = Vec::new();
    let sync_overlay_root = |root: Entity,
                             policy: Option<&AllowedOverlays>,
                             components: &Query<&ScreenComposition>,
                             layers: &mut Query<(&mut GlobalZIndex, Option<&OverlayOrder>)>,
                             nodes: &mut Query<&mut Node>,
                             interface_hidden: bool,
                             stack_len: usize|
     -> bool {
        // Use layout display, not Visibility: authored printer fades and retirement
        // exclusively own the latter. Keep roots, local state and composition alive.
        if let Ok(mut node) = nodes.get_mut(root) {
            let display = if interface_hidden {
                Display::None
            } else {
                Display::Flex
            };
            if node.display != display {
                node.display = display;
            }
        }
        let admitted = policy.is_some_and(|policy| {
            components.get(root).is_ok_and(|composition| {
                policy
                    .0
                    .iter()
                    .any(|allowed| composition.renderer.matches_allowed_overlay(allowed))
            })
        });
        if let Ok((mut layer, order)) = layers.get_mut(root) {
            let overlay_offset = order
                .map_or(crate::ui::DEFAULT_MOUNTED_OVERLAY_ORDER, |order| order.0)
                .clamp(SCREEN_OVERLAY_ORDER_MIN, SCREEN_OVERLAY_ORDER_MAX);
            // P1-2: Unadmitted overlays stay strictly inside a band below
            // SCREEN_MODAL_STALE_Z regardless of `.overlayOrder(...)`, while
            // admitted overlays sit in a disjoint band above the active modal.
            let z = if admitted {
                SCREEN_MODAL_ACTIVE_Z
                    + stack_len as i32 * SCREEN_MODAL_STRIDE
                    + 1_100
                    + overlay_offset
            } else {
                SCREEN_ACTIVE_Z.saturating_add(overlay_offset)
            };
            if layer.0 != z {
                layer.0 = z;
            }
        }
        admitted
    };
    let mut visited = Vec::new();
    for &root in overlays.roots.values() {
        visited.push(root);
        if sync_overlay_root(
            root,
            policy,
            &components,
            &mut layers,
            &mut nodes,
            state.interface_hidden,
            state.stack.len(),
        ) {
            allowed.push(root);
        }
    }
    // R2-P2-2: Keep retiring/fading overlays synchronized against the active
    // modal policy without ever re-admitting them for input.
    for root in overlays
        .retiring
        .values()
        .copied()
        .chain(closing_overlays.iter())
    {
        if visited.contains(&root) {
            continue;
        }
        visited.push(root);
        let _ = sync_overlay_root(
            root,
            policy,
            &components,
            &mut layers,
            &mut nodes,
            state.interface_hidden,
            state.stack.len(),
        );
    }
    if state.allowed_overlay_roots != allowed {
        state.allowed_overlay_roots = allowed;
    }
    if state.allowed_overlay_owner != state.active_root {
        state.allowed_overlay_owner = state.active_root;
    }
}

#[cfg(test)]
pub(super) fn spawn_screen_ui(
    commands: &mut Commands,
    asset_server: &AssetServer,
    ui_fonts: &UiFonts,
    ui_style: &UiStyle,
    screen: &ScreenSpec,
    capture_background_input: bool,
) -> SpawnedScreenUi {
    spawn_screen_ui_with_cache(
        commands,
        asset_server,
        None,
        ui_fonts,
        ui_style,
        screen,
        capture_background_input,
    )
}

pub(super) fn spawn_screen_ui_with_cache(
    commands: &mut Commands,
    asset_server: &AssetServer,
    preview_cache: Option<&mut super::save_preview::SavePreviewCache>,
    ui_fonts: &UiFonts,
    ui_style: &UiStyle,
    screen: &ScreenSpec,
    capture_background_input: bool,
) -> SpawnedScreenUi {
    let root = commands
        .spawn((
            ScreenUiRoot,
            AllowedOverlays(screen.allowed_overlays.clone()),
            super::widgets::UiLocalState::default(),
            ScreenUiNode,
            // A modal screen must own its empty area as well as its buttons.
            // Otherwise picking falls through to the dialogue advance surface.
            if capture_background_input {
                Pickable::default()
            } else {
                Pickable::IGNORE
            },
            UiTransform::IDENTITY,
            GlobalZIndex(SCREEN_ACTIVE_Z),
            screen_root_node(),
            BackgroundColor(Color::NONE),
        ))
        .id();
    if let Some(instance_id) = screen.modal_instance_id {
        commands.entity(root).insert(ModalInstanceId(instance_id));
    }

    let mut image_handles = Vec::new();
    if let Some(callback) = &screen.on_advance {
        commands
            .entity(root)
            .try_insert(super::ui_timers::UiAdvance(callback.clone()));
    }
    if let Some(callback) = &screen.on_back {
        commands
            .entity(root)
            .try_insert(super::ui_timers::UiBack(callback.clone()));
    }
    crate::input::multi_touch::mount(commands, root, screen);
    crate::input::shortcut::mount(commands, root, screen);
    if screen.horizontal_focus { commands.entity(root).insert(super::focus::HorizontalFocus); }
    if let Some(callback) = &screen.on_update {
        commands
            .entity(root)
            .insert(super::ui_timers::UiUpdate(callback.clone()));
    }
    commands
        .entity(root)
        .insert(super::ui_timers::UiTimersPaused(screen.timers_paused));
    commands
        .entity(root)
        .insert(super::clock::ScenePausePolicy(screen.pauses_scene));
    if !screen.fade_duration.is_zero() {
        commands
            .entity(root)
            .insert(super::ui_visuals::ScreenFade::new(screen.fade_duration));
    }
    if !screen.timers.is_empty() || screen.on_update.is_some() {
        commands.entity(root).insert((
            super::ui_timers::UiTimers::new(&screen.timers),
            super::ui_timers::UiTimersPaused(screen.timers_paused),
        ));
    }
    if let Some(renderer) = &screen.composition {
        commands.entity(root).insert((
            super::widgets::UiLocalState(renderer.globals.clone()),
            ScreenComposition {
                renderer: renderer.clone(),
                rendered: renderer.globals.clone(),
            },
        ));
    }
    let children = build_screen_ui_children(
        commands,
        root,
        asset_server,
        preview_cache,
        ui_fonts,
        ui_style,
        screen,
        &mut image_handles,
    );
    commands.entity(root).add_children(&children);

    if !image_handles.is_empty() {
        commands
            .entity(root)
            .insert(ScreenSessionImages::from_handles(&image_handles));
    }
    if !screen.timers.is_empty() || screen.on_update.is_some() {
        commands
            .entity(root)
            .insert(crate::render::ui_quad::UiImageAssets(image_handles.clone()));
    }

    SpawnedScreenUi {
        root,
        image_handles,
    }
}

/// Single authoritative `UiTransform` composer from `UiTransformState` channels.
pub(crate) fn compose_ui_transforms(
    mut query: Query<(&crate::ui::UiTransformState, &mut UiTransform), Changed<crate::ui::UiTransformState>>,
) {
    for (state, mut transform) in &mut query {
        let composed = state.compose();
        if *transform != composed {
            *transform = composed;
        }
    }
}

pub(crate) fn safe_area_padding(
    target: &UiSafeAreaTarget,
    insets: crate::ui::UiSafeAreaInsets,
) -> UiRect {
    UiRect {
        top: px((target.base_padding[0] + insets.top).max(0.0)),
        right: px((target.base_padding[1] + insets.right).max(0.0)),
        bottom: px((target.base_padding[2] + insets.bottom).max(0.0)),
        left: px((target.base_padding[3] + insets.left).max(0.0)),
    }
}

/// Applies `UiSafeAreaInsets` to nodes that opted into `.safeArea()` (at most once per branch).
pub(crate) fn sync_safe_area_insets(
    insets: Option<Res<crate::ui::UiSafeAreaInsets>>,
    mut targets: Query<(&UiSafeAreaTarget, &mut Node, Option<&UiButtonContent>)>,
    mut state_layers: Query<&mut Node, Without<UiSafeAreaTarget>>,
    mut last_insets: Local<Option<crate::ui::UiSafeAreaInsets>>,
) {
    let current = insets.as_deref().copied().unwrap_or_default();
    let changed = *last_insets != Some(current);
    *last_insets = Some(current);
    for (target, mut node, button_content) in &mut targets {
        if !changed && !node.is_changed() {
            continue;
        }
        let next = safe_area_padding(target, current);
        if node.padding != next {
            node.padding = next;
        }
        if let Some(content) = button_content {
            for layer in [content.hovered, content.pressed].into_iter().flatten() {
                if let Ok(mut layer_node) = state_layers.get_mut(layer) {
                    if layer_node.left != next.left {
                        layer_node.left = next.left;
                    }
                    if layer_node.right != next.right {
                        layer_node.right = next.right;
                    }
                    if layer_node.top != next.top {
                        layer_node.top = next.top;
                    }
                    if layer_node.bottom != next.bottom {
                        layer_node.bottom = next.bottom;
                    }
                }
            }
        }
    }
}

/// P1-8 & R2-P1-2: Non-contain images use `NodeImageMode::Stretch` for drawing,
/// which disables Bevy's built-in `ImageMeasure`, and compact stateful image
/// buttons swap `ImageNode.image` on hover/press. Provide an independent
/// intrinsic measure before `UiSystems::Layout` pinned to the uncropped source
/// (and always to normal artwork for `ScreenUiImageButton`) so unsized images
/// never collapse to 0x0 and hover/press artwork never shifts layout.
pub(crate) fn sync_ui_image_intrinsic_measure(
    images: Res<Assets<Image>>,
    mut image_events: MessageReader<AssetEvent<Image>>,
    atlases: Option<Res<Assets<TextureAtlasLayout>>>,
    materials: Option<Res<Assets<crate::render::ui_quad::UiQuadMaterial>>>,
    mut query: Query<
        (
            Option<&mut crate::ui::UiImageContentFit>,
            &mut bevy::ui::ContentSize,
            Option<Ref<bevy::ui::ComputedUiRenderTargetInfo>>,
            Option<Ref<ImageNode>>,
            Option<&MaterialNode<crate::render::ui_quad::UiQuadMaterial>>,
            Option<Ref<ScreenUiImageButton>>,
        ),
        Or<(With<crate::ui::UiImageContentFit>, With<ScreenUiImageButton>)>,
    >,
) {
    let any_image_event = image_events.read().count() > 0;
    for (mut fit, mut content_size, target, image_node, material_node, image_button) in &mut query {
        let src_size = if let Some(button) = image_button.as_ref() {
            // R2-P1-2: Normal artwork permanently owns intrinsic measurement for
            // compact image buttons, even while hovered or pressed art is active.
            button
                .normal_rect
                .map(|r| r.size())
                .or_else(|| {
                    button
                        .normal_atlas
                        .as_ref()
                        .and_then(|atlas| {
                            atlases
                                .as_deref()
                                .and_then(|a| atlas.texture_rect(a))
                                .map(|r| r.size().as_vec2())
                        })
                        .or_else(|| images.get(&button.normal_texture).map(Image::size_f32))
                })
        } else {
            fit.as_ref()
                .and_then(|fit| fit.source_rect.map(|r| r.size()))
                .or_else(|| {
                    image_node.as_ref().and_then(|img| {
                        img.texture_atlas
                            .as_ref()
                            .and_then(|atlas| {
                                atlases
                                    .as_deref()
                                    .and_then(|a| atlas.texture_rect(a))
                                    .map(|r| r.size().as_vec2())
                            })
                            .or_else(|| images.get(&img.image).map(Image::size_f32))
                    })
                })
                .or_else(|| {
                    material_node.and_then(|mat| {
                        materials
                            .as_deref()
                            .and_then(|mats| mats.get(&mat.0))
                            .and_then(|m| images.get(&m.image).map(Image::size_f32))
                    })
                })
        };
        let Some(src_size) = src_size else {
            continue;
        };
        if src_size.x <= 0.0 || src_size.y <= 0.0 {
            continue;
        }
        let scale_factor = target.as_ref().map_or(1.0, |t| t.scale_factor());
        let physical_size = src_size * scale_factor;
        let image_changed = image_node.as_ref().is_some_and(|i| i.is_changed());
        let button_changed = image_button.as_ref().is_some_and(|b| b.is_changed());
        let target_changed = target.as_ref().is_some_and(|t| t.is_changed());
        let stateful_image_button = image_button
            .as_ref()
            .is_some_and(|b| b.hovered_texture.is_some() || b.pressed_texture.is_some());
        let measured_differs = fit
            .as_ref()
            .is_some_and(|fit| fit.measured_size != Some(physical_size));
        if measured_differs
            || content_size.is_added()
            || image_changed
            || button_changed
            || target_changed
            || (stateful_image_button && any_image_event)
        {
            if let Some(fit) = fit.as_deref_mut() {
                fit.measured_size = Some(physical_size);
            }
            let visual_box = if fit.as_ref().is_some_and(|f| f.fit == crate::ui::ContentFit::None) {
                VisualBox::BorderBox
            } else {
                image_node
                    .as_ref()
                    .map_or(VisualBox::BorderBox, |i| i.visual_box)
            };
            content_size.set(bevy::ui::NodeMeasure::Image(
                bevy::ui::widget::ImageMeasure {
                    size: physical_size,
                    visual_box,
                },
            ));
        }
    }
}

/// Computes centered source crop and destination box size for `.contentFit(.cover | .none)`.
pub(crate) fn compute_content_fit_crop(
    fit: crate::ui::ContentFit,
    src: Rect,
    avail_box: Vec2,
) -> (Option<Rect>, Vec2) {
    let src_size = src.size();
    if src_size.x <= 0.0 || src_size.y <= 0.0 || avail_box.x <= 0.0 || avail_box.y <= 0.0 {
        return (None, avail_box);
    }
    match fit {
        crate::ui::ContentFit::Cover => {
            let src_aspect = src_size.x / src_size.y;
            let box_aspect = avail_box.x / avail_box.y;
            let (crop_w, crop_h) = if src_aspect > box_aspect {
                (src_size.y * box_aspect, src_size.y)
            } else {
                (src_size.x, src_size.x / box_aspect)
            };
            let center = src.center();
            let half = Vec2::new(crop_w, crop_h) * 0.5;
            let min = (center - half).max(src.min);
            let max = (center + half).min(src.max);
            (Some(Rect { min, max }), avail_box)
        }
        crate::ui::ContentFit::None => {
            let dest_size = avail_box.min(src_size);
            if dest_size.x >= src_size.x - 1e-3 && dest_size.y >= src_size.y - 1e-3 {
                (None, dest_size)
            } else {
                let center = src.center();
                let half = dest_size * 0.5;
                let min = (center - half).max(src.min);
                let max = (center + half).min(src.max);
                (Some(Rect { min, max }), dest_size)
            }
        }
        crate::ui::ContentFit::Contain | crate::ui::ContentFit::Stretch => (None, avail_box),
    }
}

/// Computes centered crop `ImageNode.rect` / `UiQuadMaterial.image_pixel_rect` inside
/// `source_rect` for `.contentFit(.cover | .none)` (including projected/shader
/// `MaterialNode` images and partially cropped `.none` destination centering).
pub(crate) fn sync_ui_image_content_fit(
    images: Res<Assets<Image>>,
    mut materials: Option<ResMut<Assets<crate::render::ui_quad::UiQuadMaterial>>>,
    mut redraw: crate::redraw::Redraw,
    mut query: Query<(
        &crate::ui::UiImageContentFit,
        &ComputedNode,
        &mut Node,
        Option<&mut ImageNode>,
        Option<&MaterialNode<crate::render::ui_quad::UiQuadMaterial>>,
    )>,
) {
    for (fit, computed, mut node, image_node, material_node) in &mut query {
        let box_size = computed.size() * computed.inverse_scale_factor();
        if box_size.x <= 0.0 || box_size.y <= 0.0 {
            continue;
        }
        let border = (computed.border.min_inset + computed.border.max_inset)
            * computed.inverse_scale_factor();
        let base_pad = Vec2::new(
            fit.base_padding[1] + fit.base_padding[3],
            fit.base_padding[0] + fit.base_padding[2],
        );
        let avail_box = match fit.fit {
            crate::ui::ContentFit::None => (box_size - border - base_pad).max(Vec2::ZERO),
            _ => box_size,
        };
        if avail_box.x <= 0.0 || avail_box.y <= 0.0 {
            continue;
        }

        if let Some(mut image_node) = image_node {
            let Some(img) = images.get(&image_node.image) else {
                continue;
            };
            let tex_size = img.size_f32();
            if tex_size.x <= 0.0 || tex_size.y <= 0.0 {
                continue;
            }
            let src = fit
                .source_rect
                .unwrap_or_else(|| Rect::from_corners(Vec2::ZERO, tex_size));
            let (crop, dest_size) = compute_content_fit_crop(fit.fit, src, avail_box);
            match fit.fit {
                crate::ui::ContentFit::Cover => {
                    let effective = crop.or(fit.source_rect);
                    if image_node.rect != effective {
                        image_node.rect = effective;
                    }
                    if image_node.image_mode != NodeImageMode::Stretch {
                        image_node.image_mode = NodeImageMode::Stretch;
                    }
                }
                crate::ui::ContentFit::None => {
                    let effective = crop.or(fit.source_rect);
                    if image_node.rect != effective {
                        image_node.rect = effective;
                    }
                    if image_node.image_mode != NodeImageMode::Stretch {
                        image_node.image_mode = NodeImageMode::Stretch;
                    }
                    if image_node.visual_box != VisualBox::ContentBox {
                        image_node.visual_box = VisualBox::ContentBox;
                    }
                    // P2-6: Center the native-size destination rect `min(src, box)`
                    // inside the BorderBox via ContentBox padding so partially cropped
                    // `.none` images never stretch on the uncropped axis.
                    let extra = ((avail_box - dest_size) * 0.5).max(Vec2::ZERO);
                    let next_padding = UiRect {
                        top: px(fit.base_padding[0] + extra.y),
                        right: px(fit.base_padding[1] + extra.x),
                        bottom: px(fit.base_padding[2] + extra.y),
                        left: px(fit.base_padding[3] + extra.x),
                    };
                    if node.padding != next_padding {
                        node.padding = next_padding;
                        redraw.request();
                    }
                }
                crate::ui::ContentFit::Contain | crate::ui::ContentFit::Stretch => {}
            }
        } else if let Some(mat_node) = material_node
            && let Some(materials) = materials.as_deref_mut()
            && let Some(current) = materials.get(&mat_node.0)
        {
            // P2-7: Apply identical content-fit cropping to projected keyframes
            // and shader `MaterialNode` images (including after deferred promotion).
            let Some(img) = images.get(&current.image) else {
                continue;
            };
            let tex_size = img.size_f32();
            if tex_size.x <= 0.0 || tex_size.y <= 0.0 {
                continue;
            }
            let src = fit
                .source_rect
                .unwrap_or_else(|| Rect::from_corners(Vec2::ZERO, tex_size));
            // R2-P2-8: Compute cropping against the projected quad's local edge
            // lengths rather than the rotated axis-aligned bounding box.
            let local_box = crate::render::ui_quad::projected_local_size(
                avail_box,
                current.uv_u,
                current.uv_v,
            );
            let (crop, dest_size) = compute_content_fit_crop(fit.fit, src, local_box);
            let effective = crop.or(fit.source_rect);
            let next_uv = crate::render::ui_quad::image_uv_rect(effective, tex_size);
            if current.image_pixel_rect != effective || current.image_uv_rect != next_uv {
                if let Some(mut mat) = materials.get_mut(&mat_node.0) {
                    mat.image_pixel_rect = effective;
                    mat.image_uv_rect = next_uv;
                }
                redraw.request();
            }
            if fit.fit == crate::ui::ContentFit::None {
                let extra = ((avail_box - dest_size) * 0.5).max(Vec2::ZERO);
                let next_padding = UiRect {
                    top: px(fit.base_padding[0] + extra.y),
                    right: px(fit.base_padding[1] + extra.x),
                    bottom: px(fit.base_padding[2] + extra.y),
                    left: px(fit.base_padding[3] + extra.x),
                };
                if node.padding != next_padding {
                    node.padding = next_padding;
                    redraw.request();
                }
            }
        }
    }
}

/// Advances embedding-owned UI timelines. The HKS VM only constructs the
/// serializable spec; Bevy owns clocks and presentation state.
pub(crate) fn animate_screen_ui(
    mut redraw: crate::redraw::Redraw,
    mut commands: Commands,
    time: super::ui_timers::UiClock,
    mut players: Query<(
        Entity,
        &mut UiAnimationPlayer,
        &mut UiTransform,
        Option<&mut crate::ui::UiTransformState>,
    )>,
) {
    for (entity, mut player, mut transform, mut state) in &mut players {
        let delta = time.delta(entity);
        if delta.is_zero() {
            continue;
        }
        redraw.request();
        player.elapsed += delta.as_secs_f32();
        let duration = player.spec.duration().max(f32::EPSILON);
        let raw = player.elapsed / duration;
        if let Some(phases) = &player.phases {
            let last_segment = phases.len().saturating_sub(1);
            let (from_index, to_index, local, finished) = if player.continuous_rotation {
                (0, 1, raw.fract(), false)
            } else if player.spec.repeats() {
                let segment = raw.floor() as usize % phases.len();
                (segment, (segment + 1) % phases.len(), raw.fract(), false)
            } else if raw >= last_segment as f32 {
                (last_segment, last_segment, 1.0, true)
            } else {
                let segment = raw.floor() as usize;
                (segment, segment + 1, raw.fract(), false)
            };
            let local = player.spec.sample(local);
            let (from_rotation, from_scale, from_x, from_y) = phases[from_index].values();
            let (to_rotation, to_scale, to_x, to_y) = phases[to_index].values();
            let rot = from_rotation.lerp(to_rotation, local);
            let scale = from_scale.lerp(to_scale, local);
            let ox = from_x.lerp(to_x, local);
            let oy = from_y.lerp(to_y, local);
            if let Some(state) = state.as_deref_mut() {
                state.anim_rotation = rot;
                state.anim_scale = scale;
                state.anim_offset = Vec2::new(ox, oy);
                *transform = state.compose();
            } else {
                transform.rotation = Rot2::degrees(rot);
                transform.scale = Vec2::splat(scale);
                transform.translation = Val2::new(px(ox), px(oy));
            }
            if finished {
                commands.entity(entity).try_remove::<UiAnimationPlayer>()
                    .try_insert(super::ui_keyframes::UiAnimationFinished::of(&player));
            }
            continue;
        }
        let progress = if player.spec.repeats() {
            let cycle = raw.rem_euclid(2.0);
            if cycle <= 1.0 { cycle } else { 2.0 - cycle }
        } else {
            raw.min(1.0)
        };
        let progress = player.spec.sample(progress);
        let scale = if !player.spec.repeats() && raw >= 1.0 {
            1.0
        } else {
            0.96 + progress * 0.04
        };
        if let Some(state) = state.as_deref_mut() {
            state.anim_scale = scale;
            *transform = state.compose();
        } else {
            transform.scale = Vec2::splat(scale);
        }
        if !player.spec.repeats() && raw >= 1.0 {
            commands.entity(entity).try_remove::<UiAnimationPlayer>()
                .try_insert(super::ui_keyframes::UiAnimationFinished::of(&player));
        }
    }
}

fn image_node(image: Handle<Image>, rect: Option<[f32; 4]>) -> ImageNode {
    let mut node = ImageNode::new(image);
    node.rect = rect.map(texture_rect);
    node
}

fn screen_image_node(
    image: Handle<Image>,
    rect: Option<[f32; 4]>,
    layout: &ScreenLayout,
) -> ImageNode {
    let mut image = match layout.content_fit {
        crate::ui::ContentFit::Contain => image_node(image, rect),
        crate::ui::ContentFit::Stretch
        | crate::ui::ContentFit::Cover
        | crate::ui::ContentFit::None => stretched_image_node(image, rect),
    };
    if let Some([r, g, b, a]) = layout.image_tint {
        image.color = Color::srgba(r, g, b, a);
    }
    image
}

fn stretched_image_node(image: Handle<Image>, rect: Option<[f32; 4]>) -> ImageNode {
    let mut node = image_node(image, rect).with_mode(NodeImageMode::Stretch);
    node.visual_box = VisualBox::BorderBox;
    node
}

fn texture_rect(rect: [f32; 4]) -> Rect {
    Rect::from_corners(
        Vec2::new(rect[0], rect[1]),
        Vec2::new(rect[0] + rect[2], rect[1] + rect[3]),
    )
}

fn justify_from_align(value: f32) -> JustifyContent {
    if value <= 0.25 {
        JustifyContent::FlexStart
    } else if value >= 0.75 {
        JustifyContent::FlexEnd
    } else {
        JustifyContent::Center
    }
}

fn justify_text_from_align(value: f32) -> Justify {
    if value <= 0.25 {
        Justify::Left
    } else if value >= 0.75 {
        Justify::Right
    } else {
        Justify::Center
    }
}

/// Default contrast treatment for every screen-UI glyph, including text
/// nodes, terms and button labels. Bevy renders this in the same text pass,
/// avoiding extra UI entities and keeping reactive text updates atomic.
fn default_text_outline() -> TextShadow {
    TextShadow {
        offset: Vec2::splat(1.5),
        color: Color::srgba(0.0, 0.0, 0.0, 0.92),
    }
}

pub(super) fn respond_to_button(
    value: &crate::state::StoredValue,
    runtime: &mut ScriptRuntimeState,
    screen: &mut ScreenUiState,
    responses: &mut MessageWriter<ScriptResponseMessage>,
) {
    let Some(request) = screen.waiting else { return; };
    let response = match runtime.button_response(request, value) {
        Ok(response) => response,
        Err(error) => {
            crate::script::emit_script_diagnostic("UI button response failed", &error.to_string());
            return;
        }
    };
    screen.waiting = None;
    responses.write(ScriptResponseMessage { request, response });
}

/// Centralized user-input gate shared across value buttons, choice buttons,
/// scroll containers, and callbacks (R2-P1-1).
pub(crate) fn screen_ui_user_input_allowed(
    scene: Option<&super::SceneSharedState>,
    runtime: Option<&ScriptRuntimeState>,
    pending: Option<&super::PendingScriptCommands>,
) -> bool {
    scene.is_none_or(|scene| scene.0.input_mode.enabled)
        && !runtime
            .and_then(|runtime| runtime.story())
            .is_some_and(|story| story.blocks_ui_input())
        && !pending.is_some_and(|pending| pending.is_preparing())
}

/// Enforces `ScreenUiState::accepts_input` (including closing-screen, hidden-interface,
/// and transition guards) even in minimal environments without `OverlayUiState`.
pub(crate) fn screen_root_accepts_input(
    screen_state: &ScreenUiState,
    overlays: Option<&OverlayUiState>,
    root: Entity,
) -> bool {
    if let Some(overlays) = overlays {
        screen_state.accepts_input(root, overlays)
    } else {
        !screen_state.interface_hidden
            && screen_state.closing_root.is_none()
            && !screen_state.is_transitioning()
            && screen_state.active_root == Some(root)
    }
}

pub(crate) fn handle_screen_buttons(
    mut runtime: ResMut<ScriptRuntimeState>,
    mut screen_state: ResMut<ScreenUiState>,
    mut responses: MessageWriter<ScriptResponseMessage>,
    mut clicks: MessageReader<PointerClick>,
    focus: Option<Res<super::focus::Selection>>,
    scene: Option<Res<super::SceneSharedState>>,
    pending: Option<Res<super::PendingScriptCommands>>,
    mut interaction_query: Query<
        (
            Entity,
            Ref<PickingInteraction>,
            &mut BackgroundColor,
            &mut UiTransform,
            Option<&mut crate::ui::UiTransformState>,
            Option<&mut ImageNode>,
            Ref<ScreenUiButton>,
        ),
    >,
    button_query: Query<&ScreenUiButton>,
    mut text_query: Query<&mut TextColor, With<ScreenUiButtonText>>,
    overlays: Option<Res<OverlayUiState>>,
    contents: Query<(Entity, Ref<PickingInteraction>, Ref<ScreenUiButton>, &UiButtonContent)>,
    (mut visibility, parents): (Query<&mut Visibility>, Query<&ChildOf>),
) {
    let user_input = screen_ui_user_input_allowed(
        scene.as_deref(),
        Some(&runtime),
        pending.as_deref(),
    );
    let routing_changed = screen_state.is_changed()
        || overlays.as_ref().is_some_and(|overlays| overlays.is_changed())
        || scene.as_ref().is_some_and(|scene| scene.is_changed())
        || pending.as_ref().is_some_and(|pending| pending.is_changed())
        || runtime.is_changed();
    for (entity, interaction, button, content) in &contents {
        if !routing_changed && !interaction.is_changed() && !button.is_changed() { continue; }
        let active = user_input
            && screen_root_accepts_input(&screen_state, overlays.as_deref(), button.root);
        let selected = content.selected(
            if active { super::focus::interaction(focus.as_deref(), entity, *interaction) } else { PickingInteraction::None },
            button.enabled, button.hovered_when_disabled,
        );
        // P1-7: Switch button state layers via `Visibility` only, never `Display`,
        // so normal content continuously owns measurement and siblings never shift.
        for group in [Some(content.normal), content.hovered, content.pressed].into_iter().flatten() {
            if let Ok(mut vis) = visibility.get_mut(group) {
                let target = if group == selected { Visibility::Inherited } else { Visibility::Hidden };
                if *vis != target { *vis = target; }
            }
        }
    }
    for (entity, interaction, mut color, mut transform, mut state, image, button) in &mut interaction_query {
        if !routing_changed && !interaction.is_changed() && !button.is_changed() { continue; }
        let active = user_input
            && screen_root_accepts_input(&screen_state, overlays.as_deref(), button.root);
        let interaction = if active { super::focus::interaction(focus.as_deref(), entity, *interaction) } else { PickingInteraction::None };

        let mut set_scale = |scale: f32| {
            if let Some(state) = state.as_deref_mut() {
                state.interaction_scale = scale;
                *transform = state.compose();
            } else {
                transform.scale = Vec2::splat(scale);
            }
        };

        if !button.enabled
            && !(button.hovered_when_disabled && interaction == PickingInteraction::Hovered)
        {
            set_scale(1.0);
            *color = button.insensitive_background.into();
            if let Some(text_entity) = button.text_entity
                && let Ok(mut text_color) = text_query.get_mut(text_entity)
            {
                *text_color = button.insensitive_text_color.into();
            }
            apply_screen_button_image(image, &button, false);
            continue;
        }

        match interaction {
            PickingInteraction::Pressed => {
                set_scale(button.press_scale);
                *color = button.pressed_background.into();
                if let Some(text_entity) = button.text_entity
                    && let Ok(mut text_color) = text_query.get_mut(text_entity)
                {
                    *text_color = button.pressed_text_color.into();
                }
                apply_screen_button_image(image, &button, true);
            }
            PickingInteraction::Hovered => {
                set_scale(button.hover_scale);
                *color = button.hovered_background.into();
                if let Some(text_entity) = button.text_entity
                    && let Ok(mut text_color) = text_query.get_mut(text_entity)
                {
                    *text_color = button.hovered_text_color.into();
                }
                apply_screen_button_image(image, &button, true);
            }
            PickingInteraction::None => {
                set_scale(1.0);
                *color = button.normal_background.into();
                if let Some(text_entity) = button.text_entity
                    && let Ok(mut text_color) = text_query.get_mut(text_entity)
                {
                    *text_color = button.normal_text_color.into();
                }
                apply_screen_button_image(image, &button, false);
            }
        }
    }

    if !user_input {
        clicks.clear();
        return;
    }

    for click in clicks.read() {
        if click.button != PointerButton::Primary {
            continue;
        }
        let Ok(button) = button_query.get(click.entity) else {
            continue;
        };
        if Some(button.root) != screen_state.active_root
            || !screen_root_accepts_input(&screen_state, overlays.as_deref(), button.root)
            || !button.enabled
            || super::widgets::hidden_in_hierarchy(click.entity, &visibility.as_readonly(), &parents)
        {
            continue;
        }
        if let Some(value) = &button.value {
            respond_to_button(value, &mut runtime, &mut screen_state, &mut responses);
        }
    }
}

pub(crate) fn process_ui_effects(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    audio: Res<AudioCatalog>,
    user_settings: Res<UserSettings>,
    screens: Query<&ScreenComposition>,
    mut effects: MessageReader<UiEffectMessage>,
) {
    for UiEffectMessage(effect, owner) in effects.read() {
        match effect {
            UiEffect::StopSfx { channel } => {
                let channel = channel.clone();
                commands.queue(move |world: &mut World| {
                    super::command_runtime::stop_sfx_channel(world, &channel, Duration::ZERO)
                });
            }
            UiEffect::PlaySfx { name, volume } | UiEffect::PlaySfxChannel { name, volume, .. } => {
                let Some(definition) = audio.resolve_sfx(name) else {
                    let path = owner.and_then(|root| screens.get(root).ok()).map(|screen| screen.renderer.path.as_str());
                    crate::script::emit_ui_diagnostic("UI sound effect failed", path, &format!("sound effect `{name}` is not defined"));
                    continue;
                };
                let playback_volume = apply_volume_setting(
                    *volume,
                    user_settings.sfx_gain(),
                );
                let channel = match effect {
                    UiEffect::PlaySfxChannel {
                        channel, looped, ..
                    } => Some((channel.clone(), *looped)),
                    _ => None,
                };
                if let Some((channel, _)) = &channel {
                    let channel = channel.clone();
                    commands.queue(move |world: &mut World| {
                        super::command_runtime::stop_sfx_channel(world, &channel, Duration::ZERO)
                    });
                }
                let mut sound = commands.spawn((
                    SfxChannel { volume: *volume },
                    bevy::audio::AudioPlayer::<AudioSource>(
                        asset_server.load(definition.path.clone()),
                    ),
                    (if channel.as_ref().is_some_and(|(_, looped)| *looped) {
                        PlaybackSettings::LOOP
                    } else {
                        PlaybackSettings::DESPAWN
                    })
                    .with_volume(Volume::Linear(playback_volume)),
                ));
                if let Some((channel, _)) = channel {
                    sound.insert(super::audio_runtime::NamedSfxChannel(channel));
                }
                if matches!(effect, UiEffect::PlaySfxChannel { looped: true, .. })
                    && let Some(owner) = owner
                {
                    sound.insert(UiSoundOwner(*owner));
                }
            }
            _ => warn!("state-changing UI action reached the passive effect dispatcher"),
        }
    }
}

fn apply_screen_button_image(
    mut image: Option<Mut<ImageNode>>,
    button: &ScreenUiButton,
    hovered: bool,
) {
    let Some(image) = image.as_deref_mut() else {
        return;
    };
    if hovered && let Some(texture) = button.hovered_texture.as_ref() {
        image.image = texture.clone();
        image.texture_atlas = button.hovered_atlas.clone();
        image.rect = button.hovered_rect;
    } else if let Some(texture) = button.normal_texture.as_ref() {
        image.image = texture.clone();
        image.texture_atlas = button.normal_atlas.clone();
        image.rect = button.normal_rect;
    }
}

fn image_button_art_state(button: &ScreenUiImageButton, interaction: PickingInteraction) -> usize {
    match interaction {
        PickingInteraction::Pressed if button.enabled && button.pressed_texture.is_some() => 2,
        PickingInteraction::Pressed if button.enabled && button.hovered_texture.is_some() => 1,
        PickingInteraction::Hovered if (button.enabled || button.hovered_when_disabled) && button.hovered_texture.is_some() => 1,
        _ => 0,
    }
}

pub(crate) fn handle_screen_image_buttons(
    mut runtime: ResMut<ScriptRuntimeState>,
    mut screen_state: ResMut<ScreenUiState>,
    mut responses: MessageWriter<ScriptResponseMessage>,
    mut clicks: MessageReader<PointerClick>,
    focus: Option<Res<super::focus::Selection>>,
    overlays: Option<Res<OverlayUiState>>,
    scene: Option<Res<super::SceneSharedState>>,
    pending: Option<Res<super::PendingScriptCommands>>,
    mut interaction_query: Query<(
        Entity,
        Ref<PickingInteraction>,
        &mut ImageNode,
        Option<&mut crate::ui::UiImageContentFit>,
        &mut UiTransform,
        Option<&mut crate::ui::UiTransformState>,
        Ref<ScreenUiImageButton>,
    )>,
    button_query: Query<&ScreenUiImageButton>,
    (visibility, parents): (Query<&Visibility>, Query<&ChildOf>),
) {
    let user_input = screen_ui_user_input_allowed(
        scene.as_deref(),
        Some(&runtime),
        pending.as_deref(),
    );
    let routing_changed = screen_state.is_changed()
        || overlays.as_ref().is_some_and(|overlays| overlays.is_changed())
        || scene.as_ref().is_some_and(|scene| scene.is_changed())
        || pending.as_ref().is_some_and(|pending| pending.is_changed())
        || runtime.is_changed();
    for (entity, interaction, mut image, mut content_fit, mut transform, mut state, button) in
        &mut interaction_query
    {
        if !routing_changed && !interaction.is_changed() && !button.is_changed() {
            continue;
        }
        let active = user_input
            && screen_root_accepts_input(&screen_state, overlays.as_deref(), button.root);
        let interaction = if active {
            super::focus::interaction(focus.as_deref(), entity, *interaction)
        } else {
            PickingInteraction::None
        };

        let scale = match interaction {
            PickingInteraction::Pressed if button.enabled => button.press_scale,
            PickingInteraction::Hovered if button.enabled || button.hovered_when_disabled => {
                button.hover_scale
            }
            _ => 1.0,
        };
        if let Some(state) = state.as_deref_mut() {
            state.interaction_scale = scale;
            *transform = state.compose();
        } else {
            transform.scale = Vec2::splat(scale);
        }
        let (texture, atlas, rect) = match image_button_art_state(&button, interaction) {
            2 => (
                button.pressed_texture.as_ref().expect("pressed artwork"),
                None,
                button.pressed_rect,
            ),
            1 => (
                button.hovered_texture.as_ref().expect("hover artwork"),
                button.hovered_atlas.clone(),
                button.hovered_rect,
            ),
            _ => (
                &button.normal_texture,
                button.normal_atlas.clone(),
                button.normal_rect,
            ),
        };
        if image.image != *texture {
            image.image = texture.clone();
        }
        if image.texture_atlas != atlas {
            image.texture_atlas = atlas;
        }
        if image.rect != rect {
            image.rect = rect;
        }
        if let Some(fit) = content_fit.as_deref_mut()
            && fit.source_rect != rect
        {
            fit.source_rect = rect;
        }
    }

    if !user_input {
        clicks.clear();
        return;
    }

    for click in clicks.read() {
        if click.button != PointerButton::Primary {
            continue;
        }
        let Ok(button) = button_query.get(click.entity) else {
            continue;
        };
        if Some(button.root) != screen_state.active_root
            || !screen_root_accepts_input(&screen_state, overlays.as_deref(), button.root)
            || !button.enabled
            || super::widgets::hidden_in_hierarchy(click.entity, &visibility, &parents)
        {
            continue;
        }
        if let Some(value) = &button.value {
            respond_to_button(value, &mut runtime, &mut screen_state, &mut responses);
        }
    }
}

pub(crate) fn initialize_scroll_anchors(
    mut commands: Commands,
    mut redraw: crate::redraw::Redraw,
    mut scrollables: Query<(
        Entity,
        &crate::ui::InitialScrollAnchor,
        &ComputedNode,
        &Node,
        &mut ScrollPosition,
    )>,
) {
    for (entity, initial, computed, node, mut position) in &mut scrollables {
        // Bounds are only meaningful after Bevy has laid out the viewport.
        let ready = match initial.axis {
            crate::ui::Axis::Vertical => computed.size().y > 0.0,
            crate::ui::Axis::Horizontal => computed.size().x > 0.0,
            crate::ui::Axis::Both => computed.size().x > 0.0 && computed.size().y > 0.0,
        };
        if !ready {
            continue;
        }
        let maximum = scroll_limit(computed, node);
        let next = match initial.axis {
            crate::ui::Axis::Vertical => Vec2::new(
                position.x.clamp(0.0, maximum.x),
                maximum.y * initial.anchor.fraction(),
            ),
            crate::ui::Axis::Horizontal => Vec2::new(
                maximum.x * initial.anchor.fraction(),
                position.y.clamp(0.0, maximum.y),
            ),
            crate::ui::Axis::Both => maximum * initial.anchor.fraction(),
        };
        if position.0 != next {
            position.0 = next;
            redraw.request();
        }
        commands
            .entity(entity)
            .try_remove::<crate::ui::InitialScrollAnchor>();
    }
}

pub(crate) fn clamp_scroll_bounds(
    mut scrollables: Query<
        (&ComputedNode, &Node, &mut ScrollPosition),
        (With<ScreenUiScrollable>, Changed<ComputedNode>),
    >,
    mut redraw: crate::redraw::Redraw,
) {
    for (computed, node, mut position) in &mut scrollables {
        if computed.size().x <= 0.0 && computed.size().y <= 0.0 {
            continue;
        }
        let next = position.0.clamp(Vec2::ZERO, scroll_limit(computed, node));
        if position.0 != next {
            position.0 = next;
            redraw.request();
        }
    }
}

/// Exponential momentum friction decay rate (1/s).
const SCROLL_MOMENTUM_DECAY: f32 = 5.5;
/// Momentum stops cleanly once speed falls below this threshold (logical px/s).
const SCROLL_MOMENTUM_STOP_SPEED: f32 = 8.0;
/// Smooth discrete wheel damping stiffness (1/s).
const SCROLL_SMOOTH_STIFFNESS: f32 = 20.0;
/// Smooth wheel snaps to exact target and stops once remaining distance is within this threshold (logical px).
const SCROLL_SMOOTH_STOP_EPSILON: f32 = 0.25;

fn mask_scroll_axes(v: Vec2, axis: crate::ui::Axis, node: &Node) -> Vec2 {
    let allow_x = matches!(axis, crate::ui::Axis::Horizontal | crate::ui::Axis::Both)
        && node.overflow.x == OverflowAxis::Scroll;
    let allow_y = matches!(axis, crate::ui::Axis::Vertical | crate::ui::Axis::Both)
        && node.overflow.y == OverflowAxis::Scroll;
    Vec2::new(
        if allow_x { v.x } else { 0.0 },
        if allow_y { v.y } else { 0.0 },
    )
}

fn block_bound_velocity(mut velocity: Vec2, current: Vec2, maximum: Vec2) -> Vec2 {
    if (current.x <= 0.0 && velocity.x < 0.0)
        || (current.x >= maximum.x && velocity.x > 0.0)
        || maximum.x <= 0.0
    {
        velocity.x = 0.0;
    }
    if (current.y <= 0.0 && velocity.y < 0.0)
        || (current.y >= maximum.y && velocity.y > 0.0)
        || maximum.y <= 0.0
    {
        velocity.y = 0.0;
    }
    velocity
}

pub(crate) fn handle_screen_scroll(
    mut commands: Commands,
    mut scrolls: MessageReader<PointerScroll>,
    (screen_state, overlays, scene, runtime, pending, real_time): (
        Option<Res<ScreenUiState>>,
        Option<Res<OverlayUiState>>,
        Option<Res<super::SceneSharedState>>,
        Option<Res<ScriptRuntimeState>>,
        Option<Res<super::PendingScriptCommands>>,
        Option<Res<Time<Real>>>,
    ),
    (presses, mut press_cursor, motion_events, mut motion_cursor): (
        Option<Res<Messages<PointerPress>>>,
        Local<bevy::ecs::message::MessageCursor<PointerPress>>,
        Option<Res<Messages<crate::input::ScrollMotionEvent>>>,
        Local<bevy::ecs::message::MessageCursor<crate::input::ScrollMotionEvent>>,
    ),
    roots: Query<(), With<ScreenUiRoot>>,
    mut scrollables: Query<
        (
            &ScreenUiScrollable,
            &ComputedNode,
            &Node,
            &mut ScrollPosition,
            Option<&mut crate::ui::ScreenUiScrollMotion>,
        ),
        Without<UiRetiredContent>,
    >,
    parents: Query<&ChildOf>,
) {
    if !screen_ui_user_input_allowed(
        scene.as_deref(),
        runtime.as_deref(),
        pending.as_deref(),
    ) {
        scrolls.clear();
        if let Some(presses) = presses.as_deref() {
            let _ = press_cursor.read(presses).count();
        }
        if let Some(events) = motion_events.as_deref() {
            let _ = motion_cursor.read(events).count();
        }
        return;
    }
    let find_screen_root = |mut entity: Entity| -> Option<Entity> {
        loop {
            if roots.contains(entity) {
                return Some(entity);
            }
            let Ok(parent) = parents.get(entity) else {
                return None;
            };
            entity = parent.parent();
        }
    };
    let admits = |entity: Entity| -> bool {
        let Some(screen) = screen_state.as_deref() else {
            return true;
        };
        find_screen_root(entity).is_none_or(|root| {
            screen_root_accepts_input(screen, overlays.as_deref(), root)
        })
    };

    // 1. Any new press/touch inside a scrollable cancels active momentum or wheel glide
    // so the user can "catch" a flinging scroll view cleanly.
    if let Some(presses) = presses.as_deref() {
        for press in press_cursor.read(presses) {
            let mut entity = press.entity;
            loop {
                if let Ok((_, _, _, _, motion)) = scrollables.get_mut(entity) {
                    if admits(entity) && motion.is_some() {
                        commands
                            .entity(entity)
                            .try_remove::<crate::ui::ScreenUiScrollMotion>();
                    }
                    break;
                }
                let Ok(parent) = parents.get(entity) else {
                    break;
                };
                entity = parent.parent();
            }
        }
    }

    // Track per-entity pending smooth targets written via Commands this frame so multiple
    // discrete wheel ticks in a single frame accumulate cleanly onto the same target.
    let mut pending_targets: std::collections::HashMap<Entity, Vec2> =
        std::collections::HashMap::new();

    // 2. Process wheel/trackpad/drag PointerScroll messages.
    for scroll in scrolls.read() {
        let mut entity = scroll.entity;
        loop {
            if let Ok((scrollable, computed, node, mut position, motion)) =
                scrollables.get_mut(entity)
            {
                // P1-2 & R2-P1-1: Enforce modal overlay admission on scroll routing so
                // unadmitted overlays or covered/closing modals never steal scroll events.
                if !admits(entity) {
                    break;
                }
                let unit = match scroll.unit {
                    MouseScrollUnit::Line => scrollable.speed,
                    MouseScrollUnit::Pixel => 1.0,
                };
                let maximum = scroll_limit(computed, node);
                // Clamp the old value as well: a resize or content change can
                // leave an offset beyond the new end before this input arrives.
                let current = Vec2::new(position.x, position.y).clamp(Vec2::ZERO, maximum);
                let delta = match scrollable.axis {
                    crate::ui::Axis::Vertical | crate::ui::Axis::Both => {
                        Vec2::new(scroll.x, scroll.y) * unit
                    }
                    crate::ui::Axis::Horizontal => {
                        // Allow vertical mouse wheels to drive horizontal scroll containers when x == 0.
                        let dx = if scroll.x.abs() > f32::EPSILON {
                            scroll.x
                        } else {
                            scroll.y
                        };
                        Vec2::new(dx, 0.0) * unit
                    }
                };
                if delta.is_finite() {
                    match scroll.unit {
                        MouseScrollUnit::Pixel => {
                            // Trackpad / touch / drag-scroll stays 100% immediate 1:1 and
                            // cancels any active momentum or smooth-wheel interpolation.
                            let had_pending = pending_targets.remove(&entity).is_some();
                            let had_motion = motion.is_some();
                            if let Some(mut m) = motion {
                                m.momentum_velocity = Vec2::ZERO;
                                m.smooth_target = None;
                            }
                            if had_pending || had_motion {
                                commands
                                    .entity(entity)
                                    .try_remove::<crate::ui::ScreenUiScrollMotion>();
                            }
                            let next = (current - delta).clamp(Vec2::ZERO, maximum);
                            if position.0 != next {
                                position.0 = next;
                            }
                        }
                        MouseScrollUnit::Line => {
                            if real_time.is_none() {
                                // Clockless headless test fallback: apply immediately.
                                let next = (current - delta).clamp(Vec2::ZERO, maximum);
                                if position.0 != next {
                                    position.0 = next;
                                }
                            } else {
                                let existing_target = pending_targets
                                    .get(&entity)
                                    .copied()
                                    .or_else(|| motion.as_deref().and_then(|m| m.smooth_target))
                                    .map(|t| t.clamp(Vec2::ZERO, maximum));
                                let scroll_delta = -delta;
                                // Accumulate same-direction rapid wheel ticks onto `existing_target`,
                                // but immediately rebase from `current` on any axis where the user
                                // reverses direction mid-glide so reversal feels crisp and responsive.
                                let base = match existing_target {
                                    Some(existing) => Vec2::new(
                                        if scroll_delta.x != 0.0
                                            && (existing.x - current.x) * scroll_delta.x < 0.0
                                        {
                                            current.x
                                        } else {
                                            existing.x
                                        },
                                        if scroll_delta.y != 0.0
                                            && (existing.y - current.y) * scroll_delta.y < 0.0
                                        {
                                            current.y
                                        } else {
                                            existing.y
                                        },
                                    ),
                                    None => current,
                                };
                                let target = (base + scroll_delta).clamp(Vec2::ZERO, maximum);
                                if (target - current).length() <= SCROLL_SMOOTH_STOP_EPSILON {
                                    let had_pending = pending_targets.remove(&entity).is_some();
                                    let had_motion = motion.is_some();
                                    if position.0 != target {
                                        position.0 = target;
                                    }
                                    if let Some(mut m) = motion {
                                        m.momentum_velocity = Vec2::ZERO;
                                        m.smooth_target = None;
                                    }
                                    if had_pending || had_motion {
                                        commands
                                            .entity(entity)
                                            .try_remove::<crate::ui::ScreenUiScrollMotion>();
                                    }
                                } else {
                                    pending_targets.insert(entity, target);
                                    if let Some(mut m) = motion {
                                        m.momentum_velocity = Vec2::ZERO;
                                        m.smooth_target = Some(target);
                                    } else {
                                        commands.entity(entity).try_insert(
                                            crate::ui::ScreenUiScrollMotion {
                                                momentum_velocity: Vec2::ZERO,
                                                smooth_target: Some(target),
                                            },
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
                break;
            }
            let Ok(parent) = parents.get(entity) else {
                break;
            };
            entity = parent.parent();
        }
    }

    // 3. Process ordered drag-scroll momentum / press-catch events after same-frame drag moves.
    if let Some(events) = motion_events.as_deref() {
        for event in motion_cursor.read(events) {
            match *event {
                crate::input::ScrollMotionEvent::Cancel { entity } => {
                    if let Ok((_, _, _, _, mut motion)) = scrollables.get_mut(entity)
                        && admits(entity)
                    {
                        pending_targets.remove(&entity);
                        if let Some(ref mut m) = motion {
                            m.momentum_velocity = Vec2::ZERO;
                            m.smooth_target = None;
                        }
                        commands
                            .entity(entity)
                            .try_remove::<crate::ui::ScreenUiScrollMotion>();
                    }
                }
                crate::input::ScrollMotionEvent::Fling { entity, velocity } => {
                    if let Ok((scrollable, computed, node, position, mut motion)) =
                        scrollables.get_mut(entity)
                        && admits(entity)
                    {
                        let maximum = scroll_limit(computed, node);
                        let current = position.0.clamp(Vec2::ZERO, maximum);
                        let masked = mask_scroll_axes(velocity, scrollable.axis, node);
                        let clamped = block_bound_velocity(
                            masked.clamp_length_max(crate::input::SCROLL_FLING_MAX_SPEED),
                            current,
                            maximum,
                        );
                        if clamped.is_finite()
                            && clamped.length() >= crate::input::SCROLL_FLING_MIN_SPEED
                        {
                            pending_targets.remove(&entity);
                            commands
                                .entity(entity)
                                .try_remove::<crate::ui::InitialScrollAnchor>();
                            if let Some(ref mut m) = motion {
                                m.momentum_velocity = clamped;
                                m.smooth_target = None;
                            } else {
                                commands.entity(entity).try_insert(
                                    crate::ui::ScreenUiScrollMotion {
                                        momentum_velocity: clamped,
                                        smooth_target: None,
                                    },
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Integrates active touch/drag momentum and smooth discrete-wheel scrolling each frame.
/// Calls `redraw.request()` ONLY while motion remains unsettled, and removes
/// `ScreenUiScrollMotion` as soon as settled so idle frames emit 0 redraws.
pub(crate) fn step_scroll_motion(
    mut commands: Commands,
    mut redraw: crate::redraw::Redraw,
    real_time: Option<Res<Time<Real>>>,
    screen_state: Option<Res<ScreenUiState>>,
    overlays: Option<Res<OverlayUiState>>,
    roots: Query<(), With<ScreenUiRoot>>,
    parents: Query<&ChildOf>,
    mut scrollables: Query<
        (
            Entity,
            &ScreenUiScrollable,
            &ComputedNode,
            &Node,
            &mut ScrollPosition,
            &mut crate::ui::ScreenUiScrollMotion,
        ),
        Without<UiRetiredContent>,
    >,
) {
    let Some(real_time) = real_time else {
        return;
    };
    let dt = real_time.delta_secs();
    let find_screen_root = |mut entity: Entity| -> Option<Entity> {
        loop {
            if roots.contains(entity) {
                return Some(entity);
            }
            let Ok(parent) = parents.get(entity) else {
                return None;
            };
            entity = parent.parent();
        }
    };
    for (entity, scrollable, computed, node, mut position, mut motion) in &mut scrollables {
        if let (Some(root), Some(screen)) = (find_screen_root(entity), screen_state.as_deref())
            && !screen_root_accepts_input(screen, overlays.as_deref(), root)
        {
            commands
                .entity(entity)
                .try_remove::<crate::ui::ScreenUiScrollMotion>();
            continue;
        }
        let maximum = scroll_limit(computed, node);
        let mut current = position.0.clamp(Vec2::ZERO, maximum);
        let mut still_moving = false;

        if let Some(raw_target) = motion.smooth_target {
            let target = raw_target.clamp(Vec2::ZERO, maximum);
            let remaining = target - current;
            if !remaining.is_finite() || remaining.length() <= SCROLL_SMOOTH_STOP_EPSILON {
                current = target;
                motion.smooth_target = None;
            } else if dt > 0.0 && dt.is_finite() {
                let alpha = 1.0 - (-SCROLL_SMOOTH_STIFFNESS * dt).exp();
                let next = (current + remaining * alpha).clamp(Vec2::ZERO, maximum);
                if (target - next).length() <= SCROLL_SMOOTH_STOP_EPSILON {
                    current = target;
                    motion.smooth_target = None;
                } else {
                    current = next;
                    motion.smooth_target = Some(target);
                    still_moving = true;
                }
            } else {
                motion.smooth_target = Some(target);
                still_moving = true;
            }
        }

        let mut velocity = mask_scroll_axes(motion.momentum_velocity, scrollable.axis, node);
        if !velocity.is_finite() || velocity.length() < SCROLL_MOMENTUM_STOP_SPEED {
            velocity = Vec2::ZERO;
        } else if dt > 0.0 && dt.is_finite() {
            let decay = (-SCROLL_MOMENTUM_DECAY * dt).exp();
            let step = velocity * (1.0 - decay) / SCROLL_MOMENTUM_DECAY;
            let raw_next = current + step;
            let next = raw_next.clamp(Vec2::ZERO, maximum);
            velocity = block_bound_velocity(velocity * decay, raw_next, maximum);
            current = next;
            if velocity.length() < SCROLL_MOMENTUM_STOP_SPEED {
                velocity = Vec2::ZERO;
            } else {
                still_moving = true;
            }
        } else {
            velocity = block_bound_velocity(velocity, current, maximum);
            if velocity.length() < SCROLL_MOMENTUM_STOP_SPEED {
                velocity = Vec2::ZERO;
            } else {
                still_moving = true;
            }
        }
        motion.momentum_velocity = velocity;

        if position.0 != current {
            position.0 = current;
        }
        if still_moving {
            redraw.request();
        } else {
            commands
                .entity(entity)
                .try_remove::<crate::ui::ScreenUiScrollMotion>();
        }
    }
}

fn scroll_limit(computed: &ComputedNode, node: &Node) -> Vec2 {
    // Match Taffy's scrollport bounds: subtract border thickness and reserved
    // opposite scrollbar space from the viewport box, then convert to logical px.
    let border = computed.border.min_inset + computed.border.max_inset;
    let scrollport = (computed.size() - border - computed.scrollbar_size).max(Vec2::ZERO);
    let extent = (computed.content_size() - scrollport).max(Vec2::ZERO)
        * computed.inverse_scale_factor();
    Vec2::new(
        if node.overflow.x == OverflowAxis::Scroll {
            extent.x
        } else {
            0.0
        },
        if node.overflow.y == OverflowAxis::Scroll {
            extent.y
        } else {
            0.0
        },
    )
}

pub(crate) fn handle_screen_toggles(
    mut clicks: MessageReader<PointerClick>,
    toggles: Query<&ScreenUiToggle>,
    parents: Query<&ChildOf>,
    visibility: Query<&Visibility>,
    callbacks: Query<&super::widgets::ToggleCallback>,
    mut output: MessageWriter<super::widgets::UiCallbackRequest>,
) {
    for click in clicks.read() {
        if click.button != PointerButton::Primary {
            continue;
        }
        let mut entity = click.entity;
        loop {
            if let Ok(toggle) = toggles.get(entity) {
                if let Ok(handler) = callbacks.get(entity)
                    && handler.enabled
                    && !super::widgets::hidden_in_hierarchy(entity, &visibility, &parents)
                    && let Some(callback) = &handler.callback
                {
                    output.write(super::widgets::UiCallbackRequest {
                        entity,
                        root: handler.root,
                        callback: callback.clone(),
                        arguments: vec![hiraku_script::Value::Bool(!toggle.checked)],
                        kind: super::widgets::UiCallbackKind::Input,
                    });
                    break;
                }
                break;
            }
            let Ok(parent) = parents.get(entity) else {
                break;
            };
            entity = parent.parent();
        }
    }
}

pub(super) fn should_clear_stale_screen_before_command(command: &ScriptCommand) -> bool {
    matches!(
        command,
        ScriptCommand::Dialogue(DialogueCommand::Say { .. } | DialogueCommand::AwaitAdvance { .. })
            | ScriptCommand::Character(CharacterCommand::Show { .. })
            | ScriptCommand::Video(_)
            | ScriptCommand::Runtime(RuntimeCommand::Exit | RuntimeCommand::Navigate { .. })
    )
}

#[cfg(test)]
mod dependency_tests;

#[cfg(test)]
mod layout_v05_tests;

#[cfg(test)]
mod tests;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod sync_profile_recompose_tests {
    use super::*;
    use crate::{
        script::ui::{UiContext, evaluate_ui_component_named_with_args},
        state::StoredValue,
    };
    use std::path::PathBuf;

    struct IsolatedStorageGuard {
        root: PathBuf,
        previous: PathBuf,
    }

    impl Drop for IsolatedStorageGuard {
        fn drop(&mut self) {
            let _ = futures_lite::future::block_on(hiraku_storage::wait_for_durability());
            let _ = std::env::set_current_dir(&self.previous);
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn setup_recompose_app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_resource::<TextureCatalog>()
            .init_resource::<TermCatalog>()
            .init_resource::<UiStyle>()
            .init_resource::<UiModels>()
            .init_resource::<crate::input::HirakuTextFocus>()
            .insert_resource(UiFonts {
                regular: Handle::default(),
                _fonts: vec![],
            })
            .add_systems(Update, recompose_screen_ui);
        app
    }

    fn texts_for_root(app: &mut App) -> Vec<String> {
        let mut query = app.world_mut().query::<&Text>();
        query
            .iter(app.world())
            .map(|text| text.0.clone())
            .collect()
    }

    fn spawn_screen(app: &mut App, source: &str) -> Entity {
        let screen = evaluate_ui_component_named_with_args(
            "memory://profile_sync.hks",
            source,
            UiContext::default(),
            &TextureCatalog::default(),
            &TermCatalog::default(),
            &[StoredValue::Map(BTreeMap::new())],
        )
        .expect("screen evaluates");
        let renderer = screen.composition.expect("composition");
        app.world_mut()
            .spawn((
                Node::default(),
                crate::scene::widgets::UiLocalState(renderer.globals.clone()),
                ScreenComposition {
                    rendered: renderer.globals.clone(),
                    renderer,
                },
            ))
            .id()
    }

    fn run_isolated(env_key: &str, test_fn: &str, body: impl FnOnce()) {
        if std::env::var_os(env_key).is_none() {
            let exact = format!(
                "{}::{test_fn}",
                module_path!().split_once("::").unwrap().1
            );
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &exact, "--nocapture", "--test-threads=1"])
                .env(env_key, "1")
                .status()
                .expect("spawn isolated sync profile recompose test");
            assert!(status.success(), "isolated test `{exact}` failed");
            return;
        }
        let root = std::env::temp_dir()
            .join(format!("hiraku-sync-profile-recompose-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("saves")).unwrap();
        let previous = std::env::current_dir().unwrap();
        std::env::set_current_dir(&root).unwrap();
        let _guard = IsolatedStorageGuard {
            root: root.clone(),
            previous,
        };
        crate::storage::set_storage_base_path(Some(root));
        crate::storage::initialize_runtime_storage_for_namespace("sync-profile-recompose-test");
        body();
    }

    #[test]
    fn profile_read_screen_recomposes_synchronously_when_warm_even_while_storage_writing() {
        run_isolated(
            "HIRAKU_SYNC_PROFILE_WARM_CHILD",
            "profile_read_screen_recomposes_synchronously_when_warm_even_while_storage_writing",
            || {
                crate::storage::profile::warm().expect("warm profile cache");
                crate::storage::profile::write_object(
                    "label",
                    &hiraku_script::Value::String("initial".into()),
                    &Default::default(),
                )
                .expect("write initial label");

                let mut app = setup_recompose_app();
                let root = spawn_screen(
                    &mut app,
                    r#"
                    global var step = 0
                    box {
                        let label = profile.read("label") ?: "missing"
                        if step > 0 {
                            text(f"1:{label}")
                        } else {
                            text(f"0:{label}")
                        }
                    }
                    "#,
                );

                // Hold a RuntimeActivity lease so `storage_ready()` is `false` (`Writing`),
                // matching the state during background `fsync` or async storage activity.
                let lease = hiraku_storage::begin_runtime_activity().expect("activity lease");
                assert!(
                    !crate::storage::storage_ready(),
                    "storage_ready() must be false while RuntimeActivity lease is active"
                );

                // 1. Update profile in RAM while storage is busy writing: must commit in 1 frame.
                crate::storage::profile::write_object(
                    "label",
                    &hiraku_script::Value::String("updated".into()),
                    &Default::default(),
                )
                .expect("write updated label");
                app.world_mut()
                    .resource_mut::<UiModels>()
                    .invalidate_service("profile");
                app.update();

                assert!(
                    !crate::storage::storage_ready(),
                    "lease is still held during in-frame recomposition"
                );
                assert!(
                    app.world().get::<RetainedProjection>(root).is_none(),
                    "warm profile.read recomposition must not spawn PendingRecomposition"
                );
                assert_eq!(texts_for_root(&mut app), vec!["0:updated".to_string()]);

                // 2. Toggle local structural state while storage is still busy writing: also 1 frame.
                app.world_mut()
                    .get_mut::<crate::scene::widgets::UiLocalState>(root)
                    .unwrap()
                    .0
                    .insert("profile_sync.step".into(), hiraku_script::Value::Int(1));
                app.update();

                assert!(
                    app.world().get::<RetainedProjection>(root).is_none(),
                    "local state toggle on profile.read screen must recompose synchronously"
                );
                assert_eq!(texts_for_root(&mut app), vec!["1:updated".to_string()]);

                // 3. Real runtime error (type mismatch) on warm cache reports failure cleanly
                //    without leaving RetainedProjection stuck.
                crate::storage::profile::write_object(
                    "bad_num",
                    &hiraku_script::Value::String("not-an-int".into()),
                    &Default::default(),
                )
                .expect("write mismatched type");
                let bad_root = spawn_screen(
                    &mut app,
                    r#"
                    global var trigger = false
                    box {
                        if trigger {
                            let n: Int = profile.read("bad_num") ?: 0
                            text(f"{n}")
                        }
                    }
                    "#,
                );
                app.world_mut()
                    .get_mut::<crate::scene::widgets::UiLocalState>(bad_root)
                    .unwrap()
                    .0
                    .insert("profile_sync.trigger".into(), hiraku_script::Value::Bool(true));
                app.update();
                assert!(
                    app.world().get::<RetainedProjection>(bad_root).is_none(),
                    "real render_cached errors must not fall back to async PendingRecomposition"
                );

                drop(lease);
            },
        );
    }

    #[test]
    fn cold_profile_cache_falls_back_cleanly_to_async_recomposition() {
        run_isolated(
            "HIRAKU_SYNC_PROFILE_COLD_CHILD",
            "cold_profile_cache_falls_back_cleanly_to_async_recomposition",
            || {
                crate::storage::profile::warm().expect("warm profile");
                crate::storage::profile::write_object(
                    "label",
                    &hiraku_script::Value::String("from-disk".into()),
                    &Default::default(),
                )
                .expect("write profile");
                futures_lite::future::block_on(hiraku_storage::wait_for_durability())
                    .expect("profile flush durable");

                let mut app = setup_recompose_app();
                let root = spawn_screen(
                    &mut app,
                    r#"
                    global var show = false
                    box {
                        if show {
                            text(profile.read("label") ?: "missing")
                        }
                    }
                    "#,
                );

                // Force a genuinely cold profile cache (`cached_record` -> `WouldBlock` -> `Preparing`).
                crate::storage::profile::invalidate_cache_for_test();
                assert!(crate::storage::storage_ready());
                app.world_mut()
                    .get_mut::<crate::scene::widgets::UiLocalState>(root)
                    .unwrap()
                    .0
                    .insert("profile_sync.show".into(), hiraku_script::Value::Bool(true));

                // Frame 1: `render_cached` returns `Preparing` and falls back to `PendingRecomposition`.
                app.update();
                assert!(
                    app.world().get::<RetainedProjection>(root).is_some(),
                    "cold cache must gracefully fall back to PendingRecomposition"
                );
                assert!(
                    texts_for_root(&mut app).is_empty(),
                    "old subtree stays mounted until async recomposition completes"
                );

                // Pump frames until the background worker warms the cache and commits the tree.
                let mut completed = false;
                for _ in 0..200 {
                    std::thread::sleep(Duration::from_millis(5));
                    app.update();
                    if app.world().get::<RetainedProjection>(root).is_none()
                        && texts_for_root(&mut app) == vec!["from-disk".to_string()]
                    {
                        completed = true;
                        break;
                    }
                }
                assert!(
                    completed,
                    "async fallback must complete and install the new tree (texts={:?})",
                    texts_for_root(&mut app)
                );

                // Now that the async worker warmed the cache, the next toggle is synchronous in 1 frame.
                let lease = hiraku_storage::begin_runtime_activity().expect("activity lease");
                app.world_mut()
                    .get_mut::<crate::scene::widgets::UiLocalState>(root)
                    .unwrap()
                    .0
                    .insert("profile_sync.show".into(), hiraku_script::Value::Bool(false));
                app.update();
                assert!(app.world().get::<RetainedProjection>(root).is_none());
                assert!(texts_for_root(&mut app).is_empty());
                drop(lease);
            },
        );
    }

    #[test]
    fn mutating_profile_write_and_storage_queries_in_composition_stay_async() {
        run_isolated(
            "HIRAKU_SYNC_PROFILE_ASYNC_ONLY_CHILD",
            "mutating_profile_write_and_storage_queries_in_composition_stay_async",
            || {
                crate::storage::profile::warm().expect("warm profile");
                let mut app = setup_recompose_app();

                let writer_root = spawn_screen(
                    &mut app,
                    r#"
                    global var step = 0
                    box {
                        if step > 0 {
                            profile.write("written_in_comp", step)
                            text(f"wrote:{step}")
                        }
                    }
                    "#,
                );
                let storage_root = spawn_screen(
                    &mut app,
                    r#"
                    global var step = 0
                    box {
                        if step > 0 {
                            if storage.exists("slot1") { text("occupied") } else { text("empty") }
                        }
                    }
                    "#,
                );

                // While storage is busy (`!storage_ready()`), neither screen may recompose synchronously.
                let lease = hiraku_storage::begin_runtime_activity().expect("activity lease");
                for root in [writer_root, storage_root] {
                    app.world_mut()
                        .get_mut::<crate::scene::widgets::UiLocalState>(root)
                        .unwrap()
                        .0
                        .insert("profile_sync.step".into(), hiraku_script::Value::Int(1));
                }
                app.update();
                assert!(
                    app.world().get::<RetainedProjection>(writer_root).is_some(),
                    "profile.write in composition must stay on async path"
                );
                assert!(
                    app.world().get::<RetainedProjection>(storage_root).is_some(),
                    "storage.exists in composition must stay on async path"
                );
                assert!(
                    texts_for_root(&mut app).is_empty(),
                    "neither async screen should commit while storage_ready() is false"
                );

                // Releasing the lease allows both to start `PendingRecomposition` on frame 1
                // (still async, not committed on the start frame), then finish on subsequent frames.
                drop(lease);
                assert!(crate::storage::storage_ready());
                app.update();
                assert!(app.world().get::<RetainedProjection>(writer_root).is_some());
                assert!(app.world().get::<RetainedProjection>(storage_root).is_some());

                let mut completed = false;
                for _ in 0..200 {
                    std::thread::sleep(Duration::from_millis(5));
                    app.update();
                    if app.world().get::<RetainedProjection>(writer_root).is_none()
                        && app.world().get::<RetainedProjection>(storage_root).is_none()
                    {
                        completed = true;
                        break;
                    }
                }
                assert!(completed, "both async recompositions must complete");
                let mut texts = texts_for_root(&mut app);
                texts.sort();
                assert_eq!(texts, vec!["empty".to_string(), "wrote:1".to_string()]);
            },
        );
    }

    #[test]
    fn dialogue_style_storage_queries_recompose_synchronously_after_warmup() {
        run_isolated(
            "HIRAKU_SYNC_STORAGE_QUERIES_CHILD",
            "dialogue_style_storage_queries_recompose_synchronously_after_warmup",
            || {
                let mut app = setup_recompose_app();
                // Populate an actual occupied "quick" slot with a PNG thumbnail
                // so exists/problem/thumbnail/details all resolve against real metadata.
                let save = crate::state::SaveGameData {
                    thumbnail_png: vec![137, 80, 78, 71],
                    ..Default::default()
                };
                crate::storage::write_save_data_to_root(
                    &crate::storage::save_root_path(),
                    "quick",
                    &save,
                )
                .expect("write quick slot");
                futures_lite::future::block_on(hiraku_storage::wait_for_durability())
                    .expect("quick slot durable");

                let root = spawn_screen(
                    &mut app,
                    r#"
                    global var line = 0
                    box {
                        let hasQuick = storage.exists("quick")
                        let quickErr = storage.problem("quick")
                        let quickThumb = storage.thumbnail("quick")
                        let quickTitle = storage.details("quick").title
                        if line >= 0 {
                            text(f"L{line}:{hasQuick}:{quickErr == null}:{quickThumb != null}:{quickTitle}")
                        }
                    }
                    "#,
                );

                // First recomposition after slot write warms the slot caches via async fallback
                // (or synchronously if already warmed during initial mount).
                app.world_mut()
                    .get_mut::<crate::scene::widgets::UiLocalState>(root)
                    .unwrap()
                    .0
                    .insert("profile_sync.line".into(), hiraku_script::Value::Int(1));
                let mut warmed = false;
                for _ in 0..200 {
                    app.update();
                    if app.world().get::<RetainedProjection>(root).is_none()
                        && texts_for_root(&mut app) == vec!["L1:true:true:true:".to_string()]
                    {
                        warmed = true;
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                assert!(warmed, "initial warmup must complete");
                assert!(crate::storage::storage_ready());

                // Every subsequent recomposition (10 consecutive dialogue lines) must run
                // synchronously in 0 worker frames: RetainedProjection stays None and
                // storage_ready() stays true without spawning PendingRecomposition.
                for step in 2..=11_i64 {
                    app.world_mut()
                        .get_mut::<crate::scene::widgets::UiLocalState>(root)
                        .unwrap()
                        .0
                        .insert("profile_sync.line".into(), hiraku_script::Value::Int(step));
                    app.update();
                    assert!(
                        app.world().get::<RetainedProjection>(root).is_none(),
                        "warm storage.* UI must recompose synchronously on step {step} without RetainedProjection"
                    );
                    assert!(
                        crate::storage::storage_ready(),
                        "sync cached storage.* recomposition must not acquire RuntimeActivity leases (step {step})"
                    );
                    assert_eq!(
                        texts_for_root(&mut app),
                        vec![format!("L{step}:true:true:true:")]
                    );
                }
            },
        );
    }
}
