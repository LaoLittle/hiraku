//! Package preload ownership, independent of scene ownership. Dropping a
//! preload handle never invalidates a texture still used by a visible entity.
use crate::vfs::HdpVfs;
use bevy::{asset::LoadState, prelude::*, ui::FocusPolicy};
use hiraku_hdp::dependencies::{DEPENDENCY_MANIFEST, DEPENDENCY_VERSION, DependencyManifest};
use std::{collections::{BTreeMap, BTreeSet}, sync::Arc};

/// Hosts can replace the loading presentation while keeping the same gate.
/// The engine always installs an input-blocking full-canvas root underneath it.
#[derive(Resource, Default)]
pub struct LoadingScreen {
    /// Disable the built-in black background when providing a custom renderer.
    pub custom: bool,
}

struct LoadedManifest {
    manifest: DependencyManifest,
    /// Canonical module name (e.g. `scripts.scn001_end`) -> real manifest key
    /// (e.g. `scripts/scn001-end.hks`) so navigation requests derived from
    /// `@scripts.scn001_end` resolve hyphenated `.hks` files cleanly.
    by_module: BTreeMap<String, String>,
}

impl LoadedManifest {
    fn new(manifest: DependencyManifest) -> Self {
        let mut by_module = BTreeMap::new();
        for key in manifest.windows.keys() {
            if let Ok(module) = hiraku_script::project::canonical_module_name(key) {
                by_module.entry(module).or_insert_with(|| key.clone());
            }
        }
        Self {
            manifest,
            by_module,
        }
    }

    fn resolve_window_key<'a>(&'a self, relative: &str) -> Option<&'a str> {
        if let Some((key, _)) = self.manifest.windows.get_key_value(relative) {
            return Some(key.as_str());
        }
        let module = hiraku_script::project::canonical_module_name(relative).ok()?;
        self.by_module.get(&module).map(String::as_str)
    }

    fn window<'a>(
        &'a self,
        relative: &str,
    ) -> Option<(&'a str, &'a hiraku_hdp::dependencies::ResourceGraph)> {
        if let Some((key, graph)) = self.manifest.windows.get_key_value(relative) {
            return Some((key.as_str(), graph));
        }
        let module = hiraku_script::project::canonical_module_name(relative).ok()?;
        let key = self.by_module.get(&module)?;
        self.manifest
            .windows
            .get_key_value(key)
            .map(|(k, g)| (k.as_str(), g))
    }
}

#[derive(Resource)]
pub struct ScriptDependencies {
    /// Optional lower ceiling for speculative decoded image bytes; zero disables
    /// prefetch. Each window gets at most half the available host memory and
    /// never more than 2 GiB (128 MiB if unknown). Visible assets are independent.
    pub preload_budget_bytes: u64,
    budget: budget::PreloadBudget,
    pub lookahead_steps: usize,
    pub retain_steps: usize,
    manifests: BTreeMap<String, Option<LoadedManifest>>,
    manifest_tasks: BTreeMap<String, crate::storage::StorageTask<Option<LoadedManifest>>>,
    positions_pending: bool,
    waiting_manifest: bool,
    handles: BTreeMap<String, UntypedHandle>,
    cpu_sources: BTreeSet<String>,
    requested: Option<String>,
    frontier: BTreeSet<(String, usize)>,
    positions: Vec<(String, usize)>,
    history: std::collections::VecDeque<Vec<String>>,
    /// The current forward window, excluding retained historical windows.
    ahead: BTreeSet<String>,
    pub(crate) revision: u64,
    pub(crate) closed: bool,
    pub loading: bool,
    pub error: Option<String>,
}

impl Default for ScriptDependencies {
    fn default() -> Self {
        Self {
            preload_budget_bytes: budget::MAX_PRELOAD_BYTES,
            budget: Default::default(),
            lookahead_steps: 32,
            retain_steps: 2,
            manifests: BTreeMap::new(),
            manifest_tasks: BTreeMap::new(),
            positions_pending: false,
            waiting_manifest: false,
            handles: BTreeMap::new(),
            cpu_sources: BTreeSet::new(),
            requested: None,
            frontier: BTreeSet::new(),
            positions: Vec::new(),
            history: Default::default(),
            ahead: BTreeSet::new(),
            revision: 0,
            closed: false,
            loading: false,
            error: None,
        }
    }
}

mod budget;
mod window;

/// Only execution progress changes cache ownership, never wall-clock time.
pub(crate) fn update_resource_window(
    runtime: Res<crate::script::story::ScriptRuntimeState>,
    vfs: Option<Res<crate::vfs::VfsResource>>,
    assets: Res<AssetServer>,
    mut state: ResMut<ScriptDependencies>,
) {
    if state.loading || state.error.is_some() {
        return;
    }
    let Some(vfs) = vfs else {
        return;
    };
    if !runtime
        .story()
        .is_some_and(|story| story.has_executions())
    {
        state.finish();
        return;
    }
    state.closed = false;
    let mut positions = Vec::new();
    if let Some(story) = runtime.story() {
        positions.extend(story.resource_positions());
    }
    if positions.is_empty() {
        return;
    }
    state.requested = None;
    let changed = state.positions != positions;
    if !changed && !state.positions_pending { return; }
    if changed { state.positions = positions.clone(); }
    state.positions_pending = false;
    let mut frontier = BTreeSet::new();
    for (path, offset) in positions {
        match state.ensure_manifest(&vfs.0, &path, changed) {
            Ok(false) => { state.positions_pending = true; continue; }
            Ok(true) => {}
            Err(error) => {
                warn!("resource window remains lazy: {error}");
                continue;
            }
        }
        let (root, relative) = package_path(&path);
        if let Some(Some(loaded)) = state.manifests.get(&root)
            && let Some((resolved_key, graph)) = loaded.window(&relative)
            && let Some(node) = window::locate(graph, offset)
        {
            frontier.insert((format!("{root}{resolved_key}"), node));
        }
    }
    if state.positions_pending { return; }
    state.move_window(frontier, &assets);
}

impl ScriptDependencies {
    pub(crate) fn set_cpu_sources(&mut self, paths: BTreeSet<String>) {
        self.handles
            .retain(|path, _| self.cpu_sources.contains(path) == paths.contains(path));
        self.cpu_sources = paths;
    }
    pub(crate) fn finish(&mut self) {
        self.closed = true;
        self.handles.clear();
        self.history.clear();
        self.ahead.clear();
        self.frontier.clear();
        self.positions.clear();
        self.requested = None;
        self.manifest_tasks.clear();
        self.positions_pending = false;
        self.waiting_manifest = false;
    }
    pub fn retained_images(&self) -> usize {
        self.handles.len()
    }
    pub(crate) fn protects(&self, path: &str) -> bool {
        self.handles.contains_key(path)
    }
    pub fn progress(&self, assets: &AssetServer) -> f64 {
        if self.handles.is_empty() {
            return 1.0;
        }
        self.handles
            .values()
            .filter(|h| matches!(assets.get_load_state(h.id()), Some(LoadState::Loaded)))
            .count() as f64
            / self.handles.len() as f64
    }
    fn ensure_manifest(&mut self, vfs: &Arc<HdpVfs>, script: &str, may_start: bool) -> Result<bool, String> {
        let (root, _) = package_path(script);
        if self.manifests.contains_key(&root) { return Ok(true); }
        if let Some(task) = self.manifest_tasks.get_mut(&root) {
            let Some(result) = task.take() else { return Ok(false); };
            self.manifest_tasks.remove(&root);
            self.manifests.insert(root, result?);
            return Ok(true);
        }
        // Optional lookahead retries an error only when execution moves, as it
        // did before becoming asynchronous. Mandatory navigation may retry an
        // explicitly repaired package on its next request.
        if !may_start { return Ok(true); }
        let path = format!("{root}{DEPENDENCY_MANIFEST}");
        let vfs = vfs.clone();
        self.manifest_tasks.insert(root, crate::storage::StorageTask::spawn(async move {
            if !vfs.exists(&path) { return Ok(None); }
            let source = vfs.read_bytes(&path).map_err(|error| error.to_string())?;
            let manifest: DependencyManifest = hiraku_script::bhson::from_slice_with_limits(
                &source,
                hiraku_script::bhson::Limits {
                    max_bytes: hiraku_hdp::dependencies::DEPENDENCY_MAX_BYTES,
                    max_values: hiraku_hdp::dependencies::DEPENDENCY_MAX_VALUES,
                    max_depth: hiraku_hdp::dependencies::DEPENDENCY_MAX_DEPTH,
                },
            ).map_err(|error| format!("{path}: {error}"))?;
            if manifest.version != DEPENDENCY_VERSION {
                return Err(format!("unsupported dependency manifest version {}; rebuild the package", manifest.version));
            }
            Ok(Some(LoadedManifest::new(manifest)))
        }));
        Ok(false)
    }

    fn image_bytes_for(&self, path: &str) -> Option<u64> {
        let has_scheme = path.contains("://");
        for (root, loaded) in self.manifests.iter().rev() {
            let Some(loaded) = loaded else {
                continue;
            };
            if root.is_empty() {
                if let Some(&bytes) = loaded.manifest.image_bytes.get(path) {
                    return Some(bytes);
                }
            } else {
                if let Some(relative) = path.strip_prefix(root.as_str())
                    && !relative.contains("://")
                    && let Some(&bytes) = loaded.manifest.image_bytes.get(relative)
                {
                    return Some(bytes);
                }
                if has_scheme
                    && let Some(&bytes) = loaded.manifest.image_bytes.get(path)
                {
                    return Some(bytes);
                }
            }
        }
        None
    }

    fn move_window(&mut self, frontier: BTreeSet<(String, usize)>, assets: &AssetServer) {
        self.closed = false;
        if self.frontier == frontier {
            return;
        }
        self.frontier = frontier;
        self.revision = self.revision.saturating_add(1);
        let mut ahead = Vec::new();
        for (root, loaded) in &self.manifests {
            let Some(loaded) = loaded else {
                continue;
            };
            let seeds = self.frontier.iter().filter_map(|(path, node)| {
                let (owner, relative) = package_path(path);
                if owner != *root {
                    return None;
                }
                let resolved = loaded.resolve_window_key(&relative)?.to_owned();
                Some((resolved, *node))
            });
            ahead.extend(
                window::collect(&loaded.manifest, seeds, self.lookahead_steps, 256)
                    .into_iter()
                    .map(|path| asset_path(root, &path)),
            );
        }
        // Near future wins the budget; recently traversed windows are lower priority.
        self.ahead = ahead.iter().cloned().collect();
        self.history.push_front(ahead);
        self.history.truncate(self.retain_steps.saturating_add(1));
        let mut admitted = BTreeSet::new();
        let mut remaining = self.budget.limit(
            self.preload_budget_bytes,
            bevy::platform::time::Instant::now(),
            crate::memory::available_memory_bytes,
        );
        for path in self.history.iter().flatten().map(String::as_str) {
            if remaining == 0 {
                break;
            }
            let Some(cost) = self.image_bytes_for(path) else {
                continue;
            };
            if cost != 0 && cost <= remaining && admitted.insert(path) {
                remaining -= cost;
            }
        }
        self.handles.retain(|path, _| admitted.contains(path.as_str()));
        for path in admitted {
            if !self.handles.contains_key(path) {
                let handle = if self.cpu_sources.contains(path) {
                    assets
                        .load::<crate::scene::character_composite::source::AtlasSource>(path.to_owned())
                        .untyped()
                } else {
                    crate::texture::load_static_image(assets, path.to_owned()).untyped()
                };
                self.handles.insert(path.to_owned(), handle);
            }
        }
    }

    /// Navigation waits for the target's entry window, not the whole script.
    pub(crate) fn prepare(
        &mut self,
        vfs: &Arc<HdpVfs>,
        assets: &AssetServer,
        script: &str,
    ) -> Result<bool, String> {
        if let Some(error) = &self.error {
            return Err(error.clone());
        }
        self.waiting_manifest = false;
        if self.requested.as_deref() != Some(script) {
            if !self.ensure_manifest(vfs, script, true)? {
                self.loading = true;
                self.waiting_manifest = true;
                return Ok(false);
            }
            let mut frontier = BTreeSet::new();
            let (root, relative) = package_path(script);
            if let Some(Some(loaded)) = self.manifests.get(&root) {
                let (resolved_key, graph) = loaded.window(&relative).ok_or_else(|| {
                    format!("script `{script}` is missing from the dependency manifest; rebuild the package")
                })?;
                if let Some(entry) = graph.entry {
                    frontier.insert((format!("{root}{resolved_key}"), entry));
                }
            }
            self.move_window(frontier, assets);
            self.requested = Some(script.to_owned());
        }
        self.loading = false;
        for (path, handle) in &self.handles {
            if !self.ahead.contains(path) {
                continue;
            }
            match assets.get_load_state(handle.id()) {
                Some(LoadState::Loaded) => (),
                Some(LoadState::Failed(error)) => {
                    let error = format!("failed to preload `{path}`: {error}");
                    self.error = Some(error.clone());
                    self.loading = true;
                    return Err(error);
                }
                _ => self.loading = true,
            }
        }
        Ok(!self.loading)
    }
}

fn asset_path(root: &str, path: &str) -> String {
    if path.contains("://") {
        path.into()
    } else {
        format!("{root}{path}")
    }
}
fn package_path(script: &str) -> (String, String) {
    if let Some(path) = script.strip_prefix("hdp://") {
        if let Some((archive, path)) = path.split_once('/') {
            return (format!("hdp://{archive}/"), path.into());
        }
    }
    (String::new(), script.trim_start_matches('/').into())
}

#[derive(Component)]
pub struct LoadingScreenRoot;

/// Minimum elapsed time for a resetting asset preload before painting the
/// opaque black fallback backdrop, avoiding 1-frame black flashes on fast
/// local transitions while keeping the input-blocking root active immediately.
const LOADING_BACKDROP_DELAY: std::time::Duration = std::time::Duration::from_millis(200);

pub(crate) fn loading_screen(
    mut redraw: crate::redraw::Redraw,
    mut commands: Commands,
    state: Res<ScriptDependencies>,
    config: Res<LoadingScreen>,
    mut roots: Query<(Entity, &mut BackgroundColor), With<LoadingScreenRoot>>,
    script_commands: Option<Res<crate::scene::PendingScriptCommands>>,
    mut backdrop_since: Local<Option<bevy::platform::time::Instant>>,
) {
    let source_loading = script_commands.as_ref().is_some_and(|commands| commands.is_preparing_navigation());
    let preserves_stage = script_commands.as_ref().is_some_and(|commands| commands.pending_navigation_preserves_stage());
    let loading = state.loading || source_loading;
    if loading && state.error.is_none() && (!(source_loading || state.waiting_manifest) || !hiraku_storage::has_runtime_waker()) {
        redraw.request();
    }
    if !loading {
        *backdrop_since = None;
        for (root, _) in &roots {
            commands.entity(root).try_despawn();
        }
        return;
    }
    let may_paint_black = !config.custom && state.loading && !state.waiting_manifest && !preserves_stage;
    let paint_black = if may_paint_black {
        let since = *backdrop_since.get_or_insert_with(bevy::platform::time::Instant::now);
        since.elapsed() >= LOADING_BACKDROP_DELAY
    } else {
        *backdrop_since = None;
        false
    };
    let color = if paint_black { Color::BLACK } else { Color::NONE };
    if roots.is_empty() {
        commands.spawn((
            LoadingScreenRoot,
            Node {
                position_type: PositionType::Absolute,
                width: percent(100),
                height: percent(100),
                ..Default::default()
            },
            BackgroundColor(color),
            FocusPolicy::Block,
            Pickable::default(),
            GlobalZIndex(i32::MAX - 1),
        ));
    } else {
        for (_, mut background) in &mut roots {
            if background.0 != color {
                background.0 = color;
            }
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod lookup_tests {
    use super::*;
    use hiraku_hdp::dependencies::{ResourceGraph, ResourceNode};

    #[test]
    fn image_bytes_direct_lookup_handles_roots_schemes_and_budgets() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>();
        let assets = app.world().resource::<AssetServer>();

        let hdp_manifest = DependencyManifest {
            version: DEPENDENCY_VERSION,
            image_bytes: BTreeMap::from([
                ("bg/a.png".into(), 100),
                ("bg/b.png".into(), 200),
                ("hdp://shared.hdp/common.png".into(), 50),
            ]),
            exports: BTreeMap::new(),
            resident: BTreeSet::new(),
            conservative: BTreeMap::new(),
            scripts: BTreeMap::new(),
            windows: BTreeMap::from([(
                "scripts/scn01.hks".into(),
                ResourceGraph {
                    entry: Some(0),
                    functions: BTreeMap::new(),
                    nodes: vec![ResourceNode {
                        span: [0, 10],
                        images: BTreeSet::from([
                            "bg/a.png".into(),
                            "bg/b.png".into(),
                            "hdp://shared.hdp/common.png".into(),
                        ]),
                        next: vec![],
                        calls: BTreeSet::new(),
                    }],
                },
            )]),
        };
        let root_manifest = DependencyManifest {
            version: DEPENDENCY_VERSION,
            image_bytes: BTreeMap::from([("loose.png".into(), 64)]),
            exports: BTreeMap::new(),
            resident: BTreeSet::new(),
            conservative: BTreeMap::new(),
            scripts: BTreeMap::new(),
            windows: BTreeMap::new(),
        };

        let mut state = ScriptDependencies {
            preload_budget_bytes: 160,
            lookahead_steps: 4,
            ..default()
        };
        state
            .budget
            .limit(160, bevy::platform::time::Instant::now(), || Some(1024));
        state
            .manifests
            .insert(String::new(), Some(LoadedManifest::new(root_manifest)));
        state.manifests.insert(
            "hdp://main.hdp/".into(),
            Some(LoadedManifest::new(hdp_manifest)),
        );

        assert_eq!(state.image_bytes_for("loose.png"), Some(64));
        assert_eq!(
            state.image_bytes_for("hdp://main.hdp/bg/a.png"),
            Some(100)
        );
        assert_eq!(
            state.image_bytes_for("hdp://shared.hdp/common.png"),
            Some(50)
        );
        assert_eq!(state.image_bytes_for("hdp://main.hdp/missing.png"), None);

        state.move_window(
            BTreeSet::from([("hdp://main.hdp/scripts/scn01.hks".into(), 0)]),
            assets,
        );
        // Budget is 160: bg/a.png (100) + shared common.png (50) = 150 <= 160,
        // while bg/b.png (200) is excluded by budget.
        assert!(state.protects("hdp://main.hdp/bg/a.png"));
        assert!(state.protects("hdp://shared.hdp/common.png"));
        assert!(!state.protects("hdp://main.hdp/bg/b.png"));
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod manifest_tests;
