//! Capture the canvas, prepare immutable bytes off-thread, publish in request order.
use bevy::{
    prelude::*,
    render::view::screenshot::{Screenshot, ScreenshotCaptured},
};
use crate::storage::{PreparedSlotMutation, Publication, StorageError, StorageTask};

mod checkpoint;
pub(crate) use checkpoint::{capture_snapshots, request_runtime_save, request_story_save};
use checkpoint::SnapshotRequest;

#[derive(Resource, Default)]
pub(crate) struct SavePreview {
    pub(crate) png: Vec<u8>,
    pub(crate) capture: Option<Entity>,
    pub(crate) waiting_frames: u32,
    task: Option<StorageTask<Vec<u8>>>,
    activity: Option<hiraku_storage::RuntimeActivity>,
}

impl SavePreview {
    pub(crate) fn is_capturing(&self) -> bool {
        self.capture.is_some()
    }
}

pub(crate) fn clear_world(world: &mut World) {
    let mut to_despawn = Vec::new();
    if let Some(mut preview) = world.get_resource_mut::<SavePreview>() {
        if let Some(capture) = preview.capture.take() {
            to_despawn.push(capture);
        }
        *preview = SavePreview::default();
    }
    if let Some(mut preview_cache) = world.get_resource_mut::<SavePreviewCache>() {
        preview_cache.clear();
    }
    if let Some(mut queue) = world.get_resource_mut::<SlotMutationQueue>() {
        to_despawn.extend(queue.0.drain(..));
    }
    let mut query = world.query::<(Entity, &mut PendingSlotMutation)>();
    for (entity, mut pending) in query.iter_mut(world) {
        if let Some(screenshot) = pending.cancel() {
            to_despawn.push(screenshot);
        }
        to_despawn.push(entity);
    }
    for entity in to_despawn {
        if let Ok(entity_mut) = world.get_entity_mut(entity) {
            entity_mut.despawn();
        }
    }
}

pub(crate) fn capture(commands: &mut Commands, canvas: &crate::HirakuCanvas, preview: &mut SavePreview) {
    if let Some(previous) = preview.capture.take() {
        commands.entity(previous).try_despawn();
    }
    preview.task = None;
    preview.activity = None;
    preview.png.clear();
    preview.waiting_frames = 0;
    let activity = match hiraku_storage::begin_runtime_activity() {
        Ok(activity) => activity,
        Err(error) => { warn!("failed to prepare save thumbnail: {error}"); return; }
    };
    let entity = commands.spawn(Screenshot::image(canvas.image.clone())).observe(
        |event: On<ScreenshotCaptured>, mut preview: ResMut<SavePreview>| {
            if preview.capture != Some(event.entity)
                || preview.activity.as_ref().is_none_or(|activity| !activity.is_current())
            {
                return;
            }
            preview.capture = None;
            let image = event.image.clone();
            preview.task = Some(StorageTask::spawn(prepare_preview(image)));
        },
    ).id();
    preview.capture = Some(entity);
    preview.activity = Some(activity);
}

#[derive(Resource, Default)]
pub(crate) struct SlotMutationQueue(std::collections::VecDeque<Entity>);

enum MutationInput {
    Save(crate::state::SaveGameData),
    Delete,
    Comment(String),
    Transfer { operation: crate::storage::SlotTransfer, source: String },
}

#[derive(Component)]
pub(crate) struct PendingSlotMutation {
    slot: String,
    title: String,
    root: Option<std::path::PathBuf>,
    input: Option<MutationInput>,
    snapshot: Option<SnapshotRequest>,
    image: Option<Image>,
    screenshot: Option<Entity>,
    frames: u32,
    done: Option<crate::script::story::ScriptRequestId>,
    task: Option<StorageTask<PreparedSlotMutation>>,
    activity: Option<hiraku_storage::RuntimeActivity>,
}

impl PendingSlotMutation {
    fn new(
        slot: String, root: std::path::PathBuf, input: MutationInput,
        done: Option<crate::script::story::ScriptRequestId>,
    ) -> Result<Self, StorageError> {
        let mut pending = Self::admit(slot, root, done)?;
        pending.input = Some(input);
        Ok(pending)
    }

    fn admit(
        slot: String, root: std::path::PathBuf, done: Option<crate::script::story::ScriptRequestId>,
    ) -> Result<Self, StorageError> {
        crate::storage::sanitize_slot_name(&slot)?;
        Ok(Self {
            slot, root: Some(root), input: None, snapshot: None, image: None, screenshot: None,
            title: String::new(),
            frames: 0, done, task: None, activity: Some(hiraku_storage::begin_runtime_activity()?),
        })
    }

    fn is_active(&self, runtime: &crate::script::story::ScriptRuntimeState) -> bool {
        self.activity.as_ref().is_some_and(hiraku_storage::RuntimeActivity::is_current)
            && self.done.is_none_or(|request| runtime.owns_request(request))
    }

    fn accept_screenshot(&mut self, entity: Entity, image: &Image) {
        if self.screenshot == Some(entity) && self.input.is_some() {
            self.screenshot = None;
            self.image = Some(image.clone());
        }
    }

    fn start(&mut self) {
        let input = self.input.take().expect("preparation starts once");
        let root = self.root.take().expect("preparation owns its root");
        let slot = self.slot.clone();
        let title = std::mem::take(&mut self.title);
        let image = self.image.take();
        self.task = Some(StorageTask::spawn(async move {
            match input {
                MutationInput::Save(data) => prepare_slot_save(&root, &slot, title, data, image).await,
                MutationInput::Comment(comment) => crate::storage::prepare_comment(&root, &slot, comment).map_err(|error| error.to_string()),
                MutationInput::Delete => crate::storage::prepare_delete(&root, &slot).map_err(|error| error.to_string()),
                MutationInput::Transfer { operation, source } =>
                    crate::storage::prepare_transfer(&root, operation, &source, &slot).await.map_err(|error| error.to_string()),
            }
        }));
    }

    fn cancel(&mut self) -> Option<Entity> {
        self.input = None;
        self.snapshot = None;
        self.image = None;
        self.task = None;
        self.activity = None;
        self.screenshot.take()
    }

    fn fail(
        &mut self, runtime: &mut crate::script::story::ScriptRuntimeState,
        frontend: &mut super::FrontendState, error: String,
    ) {
        let message = format!("Failed to update save slot {}: {error}", self.slot);
        frontend.notice = Some(message.clone());
        if self.done.is_none() {
            runtime.ui_storage_failure_serial = runtime.ui_storage_failure_serial.wrapping_add(1);
        }
        if self.done.is_some_and(|request| runtime.owns_request(request)) {
            runtime.fail(message);
        } else {
            crate::script::emit_script_diagnostic("Save slot operation failed", &message);
        }
        self.cancel();
    }
}

fn enqueue(commands: &mut Commands, pending: PendingSlotMutation) {
    let entity = commands.spawn(pending).id();
    commands.queue(move |world: &mut World| {
        world.resource_mut::<SlotMutationQueue>().0.push_back(entity);
    });
}


pub(crate) fn queue_delete(
    commands: &mut Commands, slot: String, done: Option<crate::script::story::ScriptRequestId>,
) -> Result<(), StorageError> {
    enqueue(commands, PendingSlotMutation::new(
        slot, crate::storage::save_root_path(), MutationInput::Delete, done,
    )?);
    Ok(())
}

pub(crate) fn queue_comment(commands: &mut Commands, slot: String, comment: String) -> Result<(), StorageError> {
    enqueue(commands, PendingSlotMutation::new(slot, crate::storage::save_root_path(), MutationInput::Comment(comment), None)?);
    Ok(())
}

pub(crate) fn queue_transfer(
    commands: &mut Commands, operation: crate::storage::SlotTransfer, source: String, destination: String,
) -> Result<(), StorageError> {
    operation.validate(&source, &destination)?;
    enqueue(commands, PendingSlotMutation::new(destination, crate::storage::save_root_path(),
        MutationInput::Transfer { operation, source }, None)?);
    Ok(())
}


pub(crate) fn tick_captures(
    mut commands: Commands,
    mut captures: Query<(Entity, &mut PendingSlotMutation)>,
    mut queue: ResMut<SlotMutationQueue>,
    mut preview: ResMut<SavePreview>,
    mut frontend: ResMut<super::FrontendState>,
    mut redraw: crate::redraw::Redraw,
    mut runtime: ResMut<crate::script::story::ScriptRuntimeState>,
) {
    if preview.activity.as_ref().is_some_and(|activity| !activity.is_current()) {
        preview.task = None;
        preview.activity = None;
        preview.png.clear();
        if let Some(capture) = preview.capture.take() {
            commands.entity(capture).try_despawn();
        }
    }
    if preview.task.is_some() {
        if let Some(result) = preview.bypass_change_detection().task.as_mut().and_then(StorageTask::take) {
            match result {
                Ok(png) => preview.png = png,
                Err(error) => warn!("failed to capture save thumbnail: {error}"),
            }
            preview.task = None;
            preview.activity = None;
            redraw.request();
        }
    } else if preview.capture.is_none() && preview.activity.is_some() {
        // The GPU capture timed out or was superseded before a task started.
        preview.activity = None;
    }
    for (entity, mut capture) in &mut captures {
        if !capture.is_active(&runtime) {
            if let Some(screenshot) = capture.cancel() {
                commands.entity(screenshot).try_despawn();
            }
            commands.entity(entity).try_despawn();
        } else if capture.screenshot.is_some() {
            redraw.request();
            capture.frames += 1;
            if capture.frames >= 180 {
                warn!("save `{}` thumbnail capture timed out; retaining the checkpoint without an image", capture.slot);
                if let Some(screenshot) = capture.screenshot.take() {
                    commands.entity(screenshot).try_despawn();
                }
            }
        }
    }
    while let Some(entity) = queue.0.front().copied() {
        let Ok((_, mut capture)) = captures.get_mut(entity) else { queue.0.pop_front(); continue; };
        if capture.activity.is_none() {
            queue.0.pop_front();
            continue;
        }
        if capture.snapshot.is_some() || capture.screenshot.is_some() { break; }
        let Some(task) = capture.task.as_mut() else { capture.start(); break; };
        let Some(prepared) = task.take() else { break; };
        capture.task = None;
        let published = prepared.and_then(|prepared| prepared.publish().map_err(|error| error.to_string()));
        match published {
            Ok(Publication::Refresh(stale)) => {
                capture.task = Some(StorageTask::spawn(async move {
                    stale.refresh().map_err(|error| error.to_string())
                }));
                break;
            }
            Ok(Publication::Queued(receipt)) => {
                if let Some(done) = capture.done {
                    runtime.storage_write_pending.insert(done, receipt);
                }
                capture.activity = None;
            }
            Err(error) => capture.fail(&mut runtime, &mut frontend, error),
        }
        queue.0.pop_front();
        commands.entity(entity).try_despawn();
        redraw.request();
    }
}

pub(crate) fn encode_thumbnail(image: Image) -> Result<Vec<u8>, String> {
    let dynamic = image.try_into_dynamic().map_err(|error| error.to_string())?;
    let resized = dynamic.thumbnail(480, 270).to_rgb8();
    let mut output = std::io::Cursor::new(Vec::new());
    resized.write_to(&mut output, image::ImageFormat::Png).map_err(|error| error.to_string())?;
    Ok(output.into_inner())
}

async fn prepare_preview(image: Image) -> Result<Vec<u8>, String> {
    #[cfg(not(target_arch = "wasm32"))]
    { encode_thumbnail(image) }
    #[cfg(target_arch = "wasm32")]
    { crate::storage_worker::encode_preview(image).await }
}

async fn prepare_slot_save(
    root: &std::path::Path, slot: &str, title: String, data: crate::state::SaveGameData, image: Option<Image>,
) -> Result<PreparedSlotMutation, String> {
    let details = crate::storage::SlotDetails::capture(title, &data);
    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut data = data;
        if let Some(image) = image {
            match encode_thumbnail(image) {
                Ok(png) => data.thumbnail_png = png,
                Err(error) => warn!("failed to capture save `{slot}` thumbnail: {error}"),
            }
        }
        crate::storage::prepare_save(root, slot, data, details).map_err(|error| error.to_string())
    }
    #[cfg(target_arch = "wasm32")]
    {
        let (encoded, error) = crate::storage_worker::encode_save(data, image).await?;
        if let Some(error) = error { warn!("failed to capture save `{slot}` thumbnail: {error}"); }
        crate::storage::prepare_encoded_save(root, slot, encoded, details).map_err(|error| error.to_string())
    }
}

/// The exit gate has drained earlier writes. Use the same thumbnail codec and
/// atomic payload/index publication as manual saves on native and web.
pub(crate) async fn publish_suspend(slot: &str, data: crate::state::SaveGameData, image: Option<Image>) -> Result<(), String> {
    let mut prepared = prepare_slot_save(&crate::storage::save_root_path(), slot, String::new(), data, image).await?;
    loop {
        match prepared.publish().map_err(|e| e.to_string())? {
            Publication::Queued(receipt) => return receipt.wait().await.map_err(|e| e.to_string()),
            Publication::Refresh(stale) => prepared = stale.refresh().map_err(|e| e.to_string())?,
        }
    }
}

pub(crate) fn decode_thumbnail(png: &[u8]) -> Result<Image, String> {
    image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .map(|image| Image::from_dynamic(image, true, bevy::asset::RenderAssetUsages::RENDER_WORLD))
        .map_err(|error| error.to_string())
}

async fn prepare_loaded_thumbnail(png: Vec<u8>) -> Result<Image, String> {
    #[cfg(not(target_arch = "wasm32"))]
    { decode_thumbnail(&png) }
    #[cfg(target_arch = "wasm32")]
    { crate::storage_worker::decode_thumbnail(png).await }
}

// A re-render overlaps old/new UI ownership. Reuse its in-flight or loaded
// asset, without pinning all pages' GPU images after those owners disappear.
struct CachedPreview {
    stamp: hiraku_storage::CacheStamp,
    handle: std::sync::Weak<bevy::asset::StrongHandle>,
}

#[derive(Resource, Default)]
pub(crate) struct SavePreviewCache(std::collections::BTreeMap<String, CachedPreview>);

impl SavePreviewCache {
    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }
}

pub(crate) fn load_image(
    server: &AssetServer,
    cache: Option<&mut SavePreviewCache>,
    path: &str,
) -> Handle<Image> {
    let Some(slot) = path.strip_prefix("save-thumbnail://") else {
        return crate::texture::load_static_image(server, path);
    };
    let root = crate::storage::save_root_path();
    load_thumbnail_with(
        server,
        cache,
        slot,
        crate::storage::slots_revision_at(&root),
        root,
        |root, slot| crate::storage::thumbnail_from_root(root, slot).map_err(|error| error.to_string()),
    )
}

fn load_thumbnail_with(
    server: &AssetServer,
    mut cache: Option<&mut SavePreviewCache>,
    slot: &str,
    stamp: hiraku_storage::CacheStamp,
    root: std::path::PathBuf,
    read_preview: impl FnOnce(&std::path::Path, &str) -> Result<Vec<u8>, String> + Send + 'static,
) -> Handle<Image> {
    if let Some(cache) = cache.as_mut() {
        if let Some(cached) = cache.0.get(slot)
            && cached.stamp == stamp
            && let Some(strong) = cached.handle.upgrade()
        {
            return Handle::Strong(strong);
        }
        cache.0.retain(|_, cached| cached.handle.strong_count() != 0);
    }
    let key = slot.to_owned();
    let handle = server.add_async(async move {
        #[cfg(target_arch = "wasm32")]
        crate::storage::prepare_thumbnail_read(&root, &key).await
            .map_err(std::io::Error::other)?;
        let result = match read_preview(&root, &key) {
            Ok(bytes) => prepare_loaded_thumbnail(bytes).await,
            Err(error) => Err(error),
        };
        result.map_err(|error| std::io::Error::other(format!("save thumbnail `{key}`: {error}")))
    });
    if let (Some(cache), Handle::Strong(strong)) = (cache, &handle) {
        cache.0.insert(
            slot.to_owned(),
            CachedPreview {
                stamp,
                handle: std::sync::Arc::downgrade(strong),
            },
        );
    }
    handle
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finish_image(app: &mut App, handle: &Handle<Image>) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !app.world().resource::<Assets<Image>>().contains(handle.id()) {
            assert!(std::time::Instant::now() < deadline, "thumbnail asset did not finish");
            app.update();
            std::thread::yield_now();
        }
    }


    #[cfg(not(target_arch = "wasm32"))]
    fn isolated(name: &str, run: impl FnOnce()) {
        const CHILD: &str = "HIRAKU_CAPTURE_TEST_CHILD";
        if std::env::var(CHILD).ok().as_deref() != Some(name) {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", name, "--nocapture", "--test-threads=1"])
                .env(CHILD, name).status().expect("isolated capture process");
            assert!(status.success(), "capture process failed");
            return;
        }
        run();
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn capture_app(runtime: crate::script::story::ScriptRuntimeState) -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(runtime)
            .init_resource::<crate::scene::FrontendState>()
            .init_resource::<SlotMutationQueue>()
            .init_resource::<SavePreview>()
            .add_systems(Update, tick_captures);
        app
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn enqueue_fixture(app: &mut App, pending: PendingSlotMutation) -> Entity {
        let entity = app.world_mut().spawn(pending).id();
        app.world_mut().resource_mut::<SlotMutationQueue>().0.push_back(entity);
        entity
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn finish_fixture(app: &mut App, entity: Entity) {
        let (wake, ready) = std::sync::mpsc::channel();
        hiraku_storage::set_runtime_waker(Some(std::sync::Arc::new(move || { let _ = wake.send(()); })));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while app.world().get_entity(entity).is_ok() {
            app.update();
            if app.world().get_entity(entity).is_ok() {
                ready.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                    .expect("reactive host must receive a completion wake");
            }
        }
        hiraku_storage::set_runtime_waker(None);
    }

    #[test]
    fn corrupt_png_fails_the_asset_instead_of_replacing_the_placeholder() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .init_resource::<SavePreviewCache>();
        let server = app.world().resource::<AssetServer>().clone();
        let stamp = hiraku_storage::CacheStamp { identity: 0, revision: 1 };
        let handle = {
            let mut cache = app.world_mut().resource_mut::<SavePreviewCache>();
            load_thumbnail_with(
                &server,
                Some(&mut cache),
                "corrupt-png",
                stamp,
                Default::default(),
                |_, _| Ok(vec![0xff]),
            )
        };
        assert!(handle.path().is_none());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            app.update();
            if app.world().resource::<AssetServer>().load_state(handle.id()).is_failed() { break; }
            assert!(std::time::Instant::now() < deadline, "invalid PNG did not fail");
            std::thread::yield_now();
        }
        assert!(!app.world().resource::<Assets<Image>>().contains(handle.id()));
    }
    #[test]
    fn thumbnail_is_an_in_memory_asset_not_a_named_asset_source() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .init_resource::<SavePreviewCache>();
        let server = app.world().resource::<AssetServer>().clone();
        let source = image::DynamicImage::new_rgb8(16, 9);
        let mut output = std::io::Cursor::new(Vec::new());
        source.write_to(&mut output, image::ImageFormat::Png).expect("synthetic PNG");
        let png = output.into_inner();
        let stamp = hiraku_storage::CacheStamp { identity: 0, revision: 1 };
        let (handle, rerender, next) = {
            let mut cache = app.world_mut().resource_mut::<SavePreviewCache>();
            let handle = load_thumbnail_with(
                &server,
                Some(&mut cache),
                "preview-reuse",
                stamp,
                Default::default(),
                move |_, _| Ok(png),
            );
            assert!(handle.path().is_none());
            let rerender = load_thumbnail_with(
                &server,
                Some(&mut cache),
                "preview-reuse",
                stamp,
                Default::default(),
                |_, _| panic!("duplicate thumbnail read"),
            );
            assert_eq!(rerender.id(), handle.id());
            let next = load_thumbnail_with(
                &server,
                Some(&mut cache),
                "preview-reuse",
                hiraku_storage::CacheStamp { revision: 2, ..stamp },
                Default::default(),
                |_, _| Err("slot deleted".into()),
            );
            assert_ne!(
                next.id(),
                handle.id(),
                "an old decode must never publish into a replacement handle"
            );
            (handle, rerender, next)
        };
        let _ = (rerender, next);
        finish_image(&mut app, &handle);
        let assets = app.world().resource::<Assets<Image>>();
        assert_eq!(assets.get(&handle).expect("decoded preview").size(), UVec2::new(16, 9));
    }

    #[test]
    fn save_preview_cache_is_isolated_across_multiple_apps_and_cleared_on_teardown() {
        let make_png = |w, h| {
            let source = image::DynamicImage::new_rgb8(w, h);
            let mut output = std::io::Cursor::new(Vec::new());
            source
                .write_to(&mut output, image::ImageFormat::Png)
                .expect("synthetic PNG");
            output.into_inner()
        };
        let mut app_a = App::new();
        app_a
            .add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .init_resource::<SavePreviewCache>();
        let mut app_b = App::new();
        app_b
            .add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>()
            .init_resource::<SavePreviewCache>();

        let stamp = hiraku_storage::CacheStamp {
            identity: 7,
            revision: 3,
        };
        let png_a = make_png(16, 9);
        let png_b = make_png(32, 18);
        let server_a = app_a.world().resource::<AssetServer>().clone();
        let server_b = app_b.world().resource::<AssetServer>().clone();

        let handle_a = {
            let mut cache_a = app_a.world_mut().resource_mut::<SavePreviewCache>();
            load_thumbnail_with(
                &server_a,
                Some(&mut cache_a),
                "shared-slot-name",
                stamp,
                Default::default(),
                move |_, _| Ok(png_a),
            )
        };
        let handle_b = {
            let mut cache_b = app_b.world_mut().resource_mut::<SavePreviewCache>();
            load_thumbnail_with(
                &server_b,
                Some(&mut cache_b),
                "shared-slot-name",
                stamp,
                Default::default(),
                move |_, _| Ok(png_b),
            )
        };

        finish_image(&mut app_a, &handle_a);
        finish_image(&mut app_b, &handle_b);
        assert_eq!(
            app_a
                .world()
                .resource::<Assets<Image>>()
                .get(&handle_a)
                .expect("app_a preview")
                .size(),
            UVec2::new(16, 9)
        );
        assert_eq!(
            app_b
                .world()
                .resource::<Assets<Image>>()
                .get(&handle_b)
                .expect("app_b preview")
                .size(),
            UVec2::new(32, 18)
        );

        // Clearing app_a's world resets app_a's SavePreviewCache without touching app_b's cache.
        clear_world(app_a.world_mut());
        let reused_b = {
            let mut cache_b = app_b.world_mut().resource_mut::<SavePreviewCache>();
            load_thumbnail_with(
                &server_b,
                Some(&mut cache_b),
                "shared-slot-name",
                stamp,
                Default::default(),
                |_, _| panic!("app_b cache must remain warm after app_a teardown"),
            )
        };
        assert_eq!(reused_b.id(), handle_b.id());

        let reloaded_a_png = make_png(24, 12);
        let reloaded_a = {
            let mut cache_a = app_a.world_mut().resource_mut::<SavePreviewCache>();
            load_thumbnail_with(
                &server_a,
                Some(&mut cache_a),
                "shared-slot-name",
                stamp,
                Default::default(),
                move |_, _| Ok(reloaded_a_png),
            )
        };
        assert_ne!(
            reloaded_a.id(),
            handle_a.id(),
            "cleared SavePreviewCache must load fresh handle even while old handle is alive"
        );
        finish_image(&mut app_a, &reloaded_a);
        assert_eq!(
            app_a
                .world()
                .resource::<Assets<Image>>()
                .get(&reloaded_a)
                .expect("reloaded app_a preview")
                .size(),
            UVec2::new(24, 12)
        );
    }
    #[test]
    fn thumbnail_is_bounded_and_png_encoded() {
        let source =
            Image::from_dynamic(image::DynamicImage::new_rgb8(1920, 1080), true, default());
        let png = encode_thumbnail(source).expect("encode thumbnail");
        let image = image::load_from_memory(&png).expect("decode thumbnail");
        assert_eq!((image.width(), image.height()), (480, 270));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn autosave_publishes_the_captured_checkpoint_with_its_preview_only_once() {
        isolated("scene::save_preview::tests::autosave_publishes_the_captured_checkpoint_with_its_preview_only_once", || {
            use serde::Deserialize;
            #[derive(Deserialize)]
            struct Index { metadata: Metadata }
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Metadata { has_thumbnail: bool }
            let image = Image::from_dynamic(image::DynamicImage::new_rgb8(1920, 1080), true, default());
            for preview in [Some(&image), None] {
                let root = std::env::temp_dir().join(format!("hiraku-autosave-{}", uuid::Uuid::new_v4()));
                let mut runtime = crate::script::story::ScriptRuntimeState::default();
                runtime.current_script = Some("alice.hks".into());
                let data = crate::script::story::capture_runtime_save_with_history(&runtime, &default(), &default())
                    .expect("capture checkpoint");
                let mut pending = PendingSlotMutation::new(
                    "auto".into(), root.clone(), MutationInput::Save(data), None,
                ).unwrap();
                if let Some(image) = preview {
                    pending.screenshot = Some(Entity::PLACEHOLDER);
                    pending.accept_screenshot(Entity::PLACEHOLDER, image);
                    pending.accept_screenshot(Entity::PLACEHOLDER, image);
                }
                runtime.current_script = Some("bob.hks".into());
                let mut app = capture_app(runtime);
                let entity = enqueue_fixture(&mut app, pending);
                finish_fixture(&mut app, entity);
                let backend = hiraku_storage::BufferedStorage::new(&root, "hiraku.save", "sav");
                bevy::tasks::block_on(backend.wait_for_durability()).expect("durable captured checkpoint");
                let files = std::fs::read_dir(&root).unwrap().map(|entry| entry.unwrap().path()).collect::<Vec<_>>();
                let record = |extension: &str| files.iter().find(|path| path.extension().is_some_and(|value| value == extension));
                let snapshot = std::fs::read(record("sav").expect("snapshot")).unwrap();
                let snapshot = crate::storage::decode_save_data(&snapshot).expect("decode checkpoint");
                assert_eq!(snapshot.resume_script, "alice.hks");
                let index: Index = hiraku_script::hson::from_slice(
                    &std::fs::read(record("hson").expect("index")).unwrap(),
                ).unwrap();
                assert_eq!(index.metadata.has_thumbnail, preview.is_some());
                if let Some(path) = record("png") {
                    let png = image::open(path).expect("saved preview");
                    assert_eq!((png.width(), png.height()), (480, 270));
                } else { assert!(preview.is_none()); }
                for _ in 0..3 { app.update(); }
                let remaining = std::fs::read_dir(&root).unwrap().map(|entry| entry.unwrap().path())
                    .collect::<std::collections::BTreeSet<_>>();
                assert_eq!(remaining, files.into_iter().collect());
                std::fs::remove_dir_all(root).unwrap();
            }
            let root = std::env::temp_dir().join(format!("hiraku-save-order-{}", uuid::Uuid::new_v4()));
            let mut app = capture_app(default());
            let mut first = PendingSlotMutation::new(
                "ordered".into(), root.clone(),
                MutationInput::Save(crate::state::SaveGameData { resume_script: "first.hks".into(), ..default() }),
                None,
            ).unwrap();
            first.image = Some(image);
            enqueue_fixture(&mut app, first);
            enqueue_fixture(&mut app, PendingSlotMutation::new(
                "ordered".into(), root.clone(), MutationInput::Delete, None,
            ).unwrap());
            let last = enqueue_fixture(&mut app, PendingSlotMutation::new(
                "ordered".into(), root.clone(),
                MutationInput::Save(crate::state::SaveGameData { resume_script: "last.hks".into(), ..default() }),
                None,
            ).unwrap());
            finish_fixture(&mut app, last);
            let backend = hiraku_storage::BufferedStorage::new(&root, "hiraku.save", "sav");
            bevy::tasks::block_on(backend.wait_for_durability()).unwrap();
            let files = std::fs::read_dir(&root).unwrap().map(|entry| entry.unwrap().path()).collect::<Vec<_>>();
            let snapshots = files.iter().filter(|path| path.extension().is_some_and(|value| value == "sav")).collect::<Vec<_>>();
            assert_eq!(snapshots.len(), 1, "ordered publication must reclaim replaced generations");
            let saved = crate::storage::decode_save_data(&std::fs::read(snapshots[0]).unwrap()).unwrap();
            assert_eq!(saved.resume_script, "last.hks");
            assert!(!files.iter().any(|path| path.extension().is_some_and(|value| value == "png")));
            std::fs::remove_dir_all(root).unwrap();
        });
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn bound_capture_waits_for_durability_and_ignores_cancelled_owner() {
        isolated("scene::save_preview::tests::bound_capture_waits_for_durability_and_ignores_cancelled_owner", || {
            use crate::script::{story::{ScriptRuntimeState, StoryRuntime, StoryRuntimeEvent}};
            use crate::script::capabilities::StoryEffect;
            let code = crate::script::story::compile_story_bytecode("capture.hks",
                "global var after = false; storage.save(\"fixture\"); after = true").unwrap();
            for outcome in ["success", "failure", "cancelled", "cancelled_after_prepare", "panic"] {
                let root = std::env::temp_dir().join(format!("hiraku-bound-capture-{}", uuid::Uuid::new_v4()));
                let mut runtime = ScriptRuntimeState::default();
                runtime.start_story(StoryRuntime::new(code.clone()).unwrap());
                let Some(StoryRuntimeEvent::TaskEffect { instance, effect: StoryEffect::SaveSlot(_), .. }) =
                    runtime.story_mut().unwrap().step().unwrap() else { panic!("storage suspension") };
                let request = runtime.register_effect_request(instance).unwrap();
                let data = crate::script::story::capture_runtime_storage_save(&runtime, &default(), &default(), request).unwrap();
                let mut pending = PendingSlotMutation::new(
                    "fixture".into(), root.clone(), MutationInput::Save(data), Some(request),
                ).unwrap();
                if outcome == "panic" {
                    pending.task = Some(StorageTask::spawn(async move { panic!("synthetic preparation panic") }));
                }
                if outcome == "failure" { std::fs::write(&root, b"not a directory").unwrap(); }
                if outcome == "cancelled" { runtime.cancel_pending_requests().unwrap(); }
                let mut app = capture_app(runtime);
                let mut gate = None;
                if outcome == "cancelled_after_prepare" {
                    let Some(MutationInput::Save(data)) = pending.input.take() else { panic!("save") };
                    let worker_root = pending.root.take().unwrap();
                    let (ready, observed) = std::sync::mpsc::channel();
                    let (release, waiting) = std::sync::mpsc::channel();
                    pending.task = Some(StorageTask::spawn(async move {
                        let prepared = crate::storage::prepare_save(&worker_root, "fixture", data, Default::default())
                            .map_err(|error| error.to_string())?;
                        ready.send(std::thread::current().id()).map_err(|error| error.to_string())?;
                        waiting.recv_timeout(std::time::Duration::from_secs(10)).map_err(|error| error.to_string())?;
                        Ok(prepared)
                    }));
                    gate = Some((observed, release));
                }
                let entity = enqueue_fixture(&mut app, pending);
                if let Some((observed, release)) = gate {
                    let worker = observed.recv_timeout(std::time::Duration::from_secs(10)).expect("prepared bytes");
                    assert_ne!(worker, std::thread::current().id(), "preparation must not block the host");
                    app.world_mut().resource_mut::<ScriptRuntimeState>().cancel_pending_requests().unwrap();
                    release.send(()).unwrap();
                }
                finish_fixture(&mut app, entity);
                let mut runtime = app.world_mut().resource_mut::<ScriptRuntimeState>();
                match outcome {
                    "success" => {
                        let receipt = runtime.storage_write_pending.get(&request).expect("owned publication").clone();
                        bevy::tasks::block_on(receipt.wait()).expect("durable capture");
                        assert!(root.is_dir());
                        assert!(runtime.response_inbox.is_empty());
                        assert_eq!(runtime.story().unwrap().export_global("capture.after").unwrap(), Some(hiraku_script::Value::Bool(false)));
                        assert_eq!(runtime.story_mut().unwrap().step().unwrap(), None);
                        runtime.settle_storage_write();
                        assert!(runtime.response_inbox.contains_key(&request));
                        std::fs::remove_dir_all(&root).unwrap();
                    }
                    "failure" | "panic" => {
                        if let Some(receipt) = runtime.storage_write_pending.get(&request).cloned() {
                            assert!(bevy::tasks::block_on(receipt.wait()).is_err());
                            runtime.settle_storage_write();
                        }
                        assert!(runtime.is_failed());
                        assert!(runtime.response_inbox.is_empty() && runtime.storage_write_pending.is_empty());
                        drop(runtime);
                        assert!(app.world().resource::<crate::scene::FrontendState>().notice.is_some());
                        if outcome == "failure" { std::fs::remove_file(&root).unwrap(); }
                        else { assert!(!root.exists()); }
                    }
                    _ => {
                        assert!(!root.exists(), "abandoned preparation must not publish");
                        assert!(!runtime.is_failed() && runtime.storage_write_pending.is_empty());
                        drop(runtime);
                        assert!(app.world().resource::<crate::scene::FrontendState>().notice.is_none());
                    }
                }
            }
        });
    }
}
