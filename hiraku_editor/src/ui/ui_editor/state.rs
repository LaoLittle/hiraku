use super::{MAX_UI_PREVIEW_TEXTURE_DIM, MAX_UI_TEXTURE_CACHE};
use crate::layout::WorkbenchWorkspaceTab;
use crate::model::EditorProject;
use crate::model::authoring::AuthoringIndex;
use crate::model::ui_document::{
    FlowMainAxis, UiDocumentModel, UiModifierCategory, UiPreviewEnvironment,
    collect_ui_image_texture_ids, parse_ui_document_entry_with_env,
};
use crate::ui::multi_window::{DetachablePanel, MultiWindowManager};
use crate::ui::start_screen::AppViewMode;
use bevy::asset::RenderAssetUsages;
use bevy::image::Image as BevyImage;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use hiraku_engine::authoring::AuthoringPreviewCatalog;
use hiraku_script::ScriptSource;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UiPreviewState {
    #[default]
    Normal,
    Hovered,
    Pressed,
    Disabled,
}

impl UiPreviewState {
    pub(super) fn short_label(self) -> &'static str {
        match self {
            Self::Normal => "Norm",
            Self::Hovered => "Hov",
            Self::Pressed => "Prs",
            Self::Disabled => "Dis",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum UiDragKind {
    Move,
    Resize,
}

#[derive(Clone, Debug)]
pub(super) struct ActiveUiDrag {
    pub(super) doc_path: String,
    pub(super) source_generation: u64,
    pub(super) source_hash: u64,
    pub(super) widget_id: usize,
    pub(super) kind: UiDragKind,
    pub(super) is_flow_child: bool,
    pub(super) entry_name: Option<String>,
    pub(super) callee_name: String,
    pub(super) invocation_span: std::ops::Range<usize>,
    pub(super) weighted_axis: Option<FlowMainAxis>,
    pub(super) layout_snapshot: UiDocumentModel,
    pub(super) start_cursor: Vec2,
    pub(super) start_rect: [f32; 4],
    pub(super) current_rect: [f32; 4],
}

#[derive(Resource)]
pub struct UiEditorState {
    pub active_doc: Option<String>,
    pub active_entry: Option<String>,
    pub selected_widget: Option<usize>,
    pub code_mode: bool,
    pub on_click_code_mode: bool,
    pub show_grid: bool,
    pub zoom: f32,
    pub preview_state: UiPreviewState,
    pub modifier_category: UiModifierCategory,
    pub screen_drawer_open: bool,
    pub model: UiDocumentModel,
    pub diagnostics: Vec<String>,
    pub(super) custom_screen_name: String,
    pub(super) screen_status_msg: Option<String>,
    pub(super) texture_filter: String,
    pub(super) draft_param_name: String,
    pub(super) draft_param_type: String,
    pub(super) draft_import_names: String,
    pub(super) draft_import_module: String,
    pub(super) draft_var_name: String,
    pub(super) draft_var_type: String,
    pub(super) draft_var_init: String,
    pub(super) draft_helper_name: String,
    pub(super) draft_helper_params: String,
    pub(super) draft_helper_ret: String,
    pub(super) draft_helper_body: String,
    pub(super) last_project_revision: u64,
    pub(super) last_active_doc: Option<String>,
    pub(super) last_active_entry: Option<String>,
    pub(super) last_doc_source_hash: u64,
    pub(super) last_asset_count: usize,
    pub(super) left_dirty: bool,
    pub(super) canvas_dirty: bool,
    pub(super) inspector_dirty: bool,
    pub(super) diag_dirty: bool,
    pub(super) pending_code_seed: bool,
    pub(super) pending_field_seed: bool,
    pub(super) drag: Option<ActiveUiDrag>,
    pub(super) catalog: Option<AuthoringPreviewCatalog>,
    pub(super) catalog_root: Option<PathBuf>,
    pub(super) texture_handles: HashMap<String, Option<Handle<BevyImage>>>,
    pub(super) texture_cache_order: VecDeque<String>,
    pub(super) preview_image_sizes: HashMap<String, Option<Vec2>>,
    pub preview_viewport_size: Option<(u32, u32)>,
    pub preview_safe_area_insets: [f32; 4],
    pub(super) canvas_scale: f32,
    pub(super) authoring_index: AuthoringIndex,
}

impl Default for UiEditorState {
    fn default() -> Self {
        Self {
            active_doc: None,
            active_entry: None,
            selected_widget: None,
            code_mode: false,
            on_click_code_mode: false,
            show_grid: true,
            zoom: 1.0,
            preview_state: UiPreviewState::Normal,
            modifier_category: UiModifierCategory::Layout,
            screen_drawer_open: false,
            model: UiDocumentModel::default(),
            diagnostics: Vec::new(),
            custom_screen_name: String::new(),
            screen_status_msg: None,
            texture_filter: String::new(),
            draft_param_name: String::new(),
            draft_param_type: "Int".to_string(),
            draft_import_names: String::new(),
            draft_import_module: "@ui.locale".to_string(),
            draft_var_name: String::new(),
            draft_var_type: "Int".to_string(),
            draft_var_init: "0".to_string(),
            draft_helper_name: String::new(),
            draft_helper_params: String::new(),
            draft_helper_ret: "String".to_string(),
            draft_helper_body: "\"\"".to_string(),
            last_project_revision: u64::MAX,
            last_active_doc: None,
            last_active_entry: None,
            last_doc_source_hash: 0,
            last_asset_count: usize::MAX,
            left_dirty: true,
            canvas_dirty: true,
            inspector_dirty: true,
            diag_dirty: false,
            pending_code_seed: false,
            pending_field_seed: false,
            drag: None,
            catalog: None,
            catalog_root: None,
            texture_handles: HashMap::new(),
            texture_cache_order: VecDeque::new(),
            preview_image_sizes: HashMap::new(),
            preview_viewport_size: None,
            preview_safe_area_insets: [0.0; 4],
            canvas_scale: 0.35,
            authoring_index: AuthoringIndex::default(),
        }
    }
}

impl UiEditorState {
    pub(super) fn effective_index<'a>(&'a self, project: &'a EditorProject) -> &'a AuthoringIndex {
        if self.authoring_index.index_generation >= project.authoring_index.index_generation
            && !self.authoring_index.documents.is_empty()
        {
            &self.authoring_index
        } else {
            &project.authoring_index
        }
    }

    pub(super) fn invalidate_textures(&mut self) {
        self.catalog = None;
        self.catalog_root = None;
        self.texture_handles.clear();
        self.texture_cache_order.clear();
        self.preview_image_sizes.clear();
    }

    /// Builds the authoritative [`UiPreviewEnvironment`] from the live project design canvas,
    /// preview viewport/safe-area configuration, and resolved intrinsic image dimensions (R2-P2-7).
    pub fn build_preview_environment(
        &mut self,
        project: &EditorProject,
        source: &str,
    ) -> UiPreviewEnvironment {
        let viewport_size = self.preview_viewport_size.unwrap_or(project.canvas_size);
        let mut env = UiPreviewEnvironment::from_canvas(viewport_size)
            .with_design_size(project.canvas_size)
            .with_safe_area_insets(self.preview_safe_area_insets);

        let image_ids = collect_ui_image_texture_ids(source);
        if !image_ids.is_empty() {
            if self.catalog.is_none()
                || self.catalog_root.as_deref() != Some(project.root.as_path())
            {
                self.catalog = AuthoringPreviewCatalog::load_with_overlay(
                    &project.root,
                    &project.psd_overlay,
                )
                .ok();
                self.catalog_root = Some(project.root.clone());
                self.preview_image_sizes.clear();
            }
            let mut resolved = HashMap::new();
            for tex_id in image_ids {
                let cached = if let Some(entry) = self.preview_image_sizes.get(&tex_id) {
                    *entry
                } else {
                    let measured = self
                        .catalog
                        .as_ref()
                        .and_then(|cat| cat.resolve_texture(&tex_id).ok())
                        .and_then(|spec| {
                            if let Some([_, _, rw, rh]) = spec.rect
                                && rw > 0.0
                                && rh > 0.0
                            {
                                Some(Vec2::new(rw, rh))
                            } else {
                                image::image_dimensions(&spec.image_path)
                                    .ok()
                                    .filter(|&(w, h)| w > 0 && h > 0)
                                    .map(|(w, h)| Vec2::new(w as f32, h as f32))
                            }
                        });
                    self.preview_image_sizes.insert(tex_id.clone(), measured);
                    measured
                };
                if let Some(dim) = cached {
                    resolved.insert(tex_id, dim);
                }
            }
            env = env.with_image_sizes(resolved);
        }
        env
    }

    pub(super) fn resolve_texture_handle(
        &mut self,
        texture_id: &str,
        project: &EditorProject,
        images: &mut Assets<BevyImage>,
    ) -> Option<Handle<BevyImage>> {
        if let Some(cached) = self.texture_handles.get(texture_id).cloned() {
            if let Some(pos) = self
                .texture_cache_order
                .iter()
                .position(|k| k.as_str() == texture_id)
            {
                self.texture_cache_order.remove(pos);
            }
            self.texture_cache_order.push_back(texture_id.to_string());
            return cached;
        }
        if self.catalog.is_none() || self.catalog_root.as_deref() != Some(project.root.as_path()) {
            self.catalog =
                AuthoringPreviewCatalog::load_with_overlay(&project.root, &project.psd_overlay)
                    .ok();
            self.catalog_root = Some(project.root.clone());
        }
        let loaded = (|| {
            let spec = self.catalog.as_ref()?.resolve_texture(texture_id).ok()?;
            let dyn_img = image::open(&spec.image_path).ok()?;
            let mut rgba = dyn_img.to_rgba8();
            if let Some([rx, ry, rw, rh]) = spec.rect {
                let x = (rx.max(0.0).round() as u32).min(rgba.width().saturating_sub(1));
                let y = (ry.max(0.0).round() as u32).min(rgba.height().saturating_sub(1));
                let w = (rw.max(1.0).round() as u32).min(rgba.width().saturating_sub(x));
                let h = (rh.max(1.0).round() as u32).min(rgba.height().saturating_sub(y));
                if w > 0 && h > 0 {
                    rgba = image::imageops::crop_imm(&rgba, x, y, w, h).to_image();
                }
            }
            let (mut w, mut h) = rgba.dimensions();
            if w == 0 || h == 0 {
                return None;
            }
            if w > MAX_UI_PREVIEW_TEXTURE_DIM || h > MAX_UI_PREVIEW_TEXTURE_DIM {
                let scale = (MAX_UI_PREVIEW_TEXTURE_DIM as f32 / w.max(h) as f32).min(1.0);
                let nw = ((w as f32 * scale).round() as u32).max(1);
                let nh = ((h as f32 * scale).round() as u32).max(1);
                rgba = image::imageops::resize(
                    &rgba,
                    nw,
                    nh,
                    image::imageops::FilterType::Triangle,
                );
                w = nw;
                h = nh;
            }
            let bevy_img = BevyImage::new(
                Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                TextureDimension::D2,
                rgba.into_raw(),
                TextureFormat::Rgba8UnormSrgb,
                RenderAssetUsages::RENDER_WORLD,
            );
            Some(images.add(bevy_img))
        })();

        self.texture_handles
            .insert(texture_id.to_string(), loaded.clone());
        self.texture_cache_order.push_back(texture_id.to_string());
        while self.texture_handles.len() > MAX_UI_TEXTURE_CACHE {
            if let Some(oldest) = self.texture_cache_order.pop_front() {
                self.texture_handles.remove(&oldest);
            } else {
                break;
            }
        }
        loaded
    }
}

pub(super) fn quick_hash(s: &str) -> u64 {
    use std::hash::BuildHasher;
    foldhash::fast::FixedState::with_seed(0).hash_one(s)
}

pub(super) fn collect_ui_doc_paths(project: &EditorProject) -> Vec<String> {
    let mut paths: Vec<String> = project
        .documents
        .iter()
        .filter(|(p, d)| p.ends_with(".hks") && d.is_ui_script)
        .map(|(p, _)| p.clone())
        .collect();
    paths.sort();
    paths
}

pub(super) fn normalize_custom_ui_path(raw: &str) -> String {
    let cleaned = raw
        .trim()
        .replace('\\', "/")
        .trim_matches('/')
        .to_string();
    let base = if cleaned.is_empty() {
        "ui/custom_screen.hks".to_string()
    } else if cleaned.starts_with("ui/") {
        cleaned
    } else {
        format!("ui/{cleaned}")
    };
    if base.ends_with(".hks") {
        base
    } else {
        format!("{base}.hks")
    }
}

pub(super) fn title_from_ui_path(path: &str) -> String {
    let stem = path
        .rsplit('/')
        .next()
        .unwrap_or(path)
        .strip_suffix(".hks")
        .unwrap_or(path);
    stem.split(['_', '-'])
        .filter(|s| !s.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn sync_ui_editor_model(
    view_mode: Res<AppViewMode>,
    workspace_tab: Res<WorkbenchWorkspaceTab>,
    multi_window: Res<MultiWindowManager>,
    project: Res<EditorProject>,
    mut state: ResMut<UiEditorState>,
) {
    let ui_active = *workspace_tab == WorkbenchWorkspaceTab::Ui
        || multi_window.is_detached(DetachablePanel::UiEditor);
    if *view_mode != AppViewMode::Workbench || !ui_active {
        return;
    }

    let doc_missing = state
        .active_doc
        .as_deref()
        .is_none_or(|p| !project.documents.contains_key(p));
    if doc_missing {
        let ui_paths = collect_ui_doc_paths(&project);
        state.active_doc = ui_paths
            .iter()
            .find(|p| p.ends_with("dialogue.hks"))
            .or_else(|| ui_paths.first())
            .cloned();
        state.active_entry = None;
        state.selected_widget = None;
        state.left_dirty = true;
        state.canvas_dirty = true;
        state.inspector_dirty = true;
        state.pending_code_seed = true;
    }

    let source_hash = state
        .active_doc
        .as_deref()
        .and_then(|p| project.documents.get(p))
        .map(|d| quick_hash(&d.source))
        .unwrap_or(0);

    // Cancel any in-flight canvas drag immediately if the active document, source generation,
    // source content, or active entry changed underneath it (e.g. Cmd+Z undo during drag: R2-P0-1).
    if let Some(drag) = state.drag.as_ref() {
        let stale = state.active_doc.as_deref() != Some(drag.doc_path.as_str())
            || project.documents.get(&drag.doc_path).is_none_or(|d| {
                d.source_generation != drag.source_generation
                    || quick_hash(&d.source) != drag.source_hash
            })
            || (state.active_entry.is_some()
                && drag.entry_name.is_some()
                && state.active_entry != drag.entry_name);
        if stale {
            state.drag = None;
            state.canvas_dirty = true;
        }
    }

    let asset_sig =
        project.assets.engine_catalog.textures.len() ^ (project.psd_sources.len() << 16);
    if state.last_asset_count != asset_sig
        || state.catalog_root.as_deref() != Some(project.root.as_path())
    {
        state.invalidate_textures();
        state.last_asset_count = asset_sig;
        state.canvas_dirty = true;
    }

    let project_changed = state.last_project_revision != project.revision;
    let doc_changed = state.last_active_doc != state.active_doc
        || state.last_active_entry != state.active_entry
        || state.last_doc_source_hash != source_hash;
    let tab_changed = workspace_tab.is_changed();

    if project_changed || doc_changed || tab_changed {
        state.last_project_revision = project.revision;
        state.authoring_index.sync_project(&project);
        if project_changed {
            state.left_dirty = true;
        }
        if doc_changed || tab_changed {
            state.last_active_doc = state.active_doc.clone();
            state.last_active_entry = state.active_entry.clone();
            state.last_doc_source_hash = source_hash;

            if let Some(path) = state.active_doc.clone()
                && let Some(doc) = project.documents.get(&path)
            {
                let env = state.build_preview_environment(&project, &doc.source);
                state.model = parse_ui_document_entry_with_env(
                    &doc.source,
                    &env,
                    state.active_entry.as_deref(),
                );
                state.active_entry = state.model.outline.active_entry_name.clone();
                state.last_active_entry = state.active_entry.clone();
                if state
                    .selected_widget
                    .is_some_and(|id| id >= state.model.nodes.len())
                {
                    state.selected_widget = state.model.nodes.first().map(|n| n.id);
                }
                if state.selected_widget.is_none() {
                    state.selected_widget = state
                        .model
                        .nodes
                        .iter()
                        .find(|n| !n.is_root_widget())
                        .or_else(|| state.model.nodes.first())
                        .map(|n| n.id);
                }
                state.diag_dirty = true;
            } else {
                state.model = UiDocumentModel::default();
                state.diagnostics.clear();
                state.selected_widget = None;
                state.diag_dirty = false;
            }
            state.left_dirty = true;
            state.canvas_dirty = true;
            state.inspector_dirty = true;
            state.pending_field_seed = true;
            if !state.code_mode {
                state.pending_code_seed = true;
            }
        }
    }

    // Validate only the active UI `.hks` entry (plus its transitive UI/declaration `@` closure)
    // once editing/dragging settles, avoiding full-project Story+UI compilation stalls.
    if state.diag_dirty && state.drag.is_none() {
        state.diag_dirty = false;
        if let Some(path) = state.active_doc.clone()
            && project.documents.contains_key(&path)
        {
            let relevant_sources: Vec<ScriptSource> = project
                .documents
                .values()
                .map(|d| ScriptSource {
                    path: d.path.clone(),
                    namespace: None,
                    source: d.source.clone(),
                })
                .collect();
            let diags = hiraku_engine::authoring::check_ui_entry_source(&path, &relevant_sources);
            let next_diags: Vec<String> = diags
                .into_iter()
                .filter(|d| {
                    d.labels
                        .first()
                        .is_none_or(|l| l.source.as_str() == path.as_str())
                })
                .map(|d| d.message)
                .collect();
            if state.diagnostics != next_diags {
                state.diagnostics = next_diags;
                state.inspector_dirty = true;
            }
        }
    }
}

pub(super) fn apply_ui_source_edit(project: &mut EditorProject, state: &mut UiEditorState, new_source: String) {
    let Some(path) = state.active_doc.clone() else {
        return;
    };
    let env = state.build_preview_environment(project, &new_source);
    state.model = parse_ui_document_entry_with_env(
        &new_source,
        &env,
        state.active_entry.as_deref(),
    );
    state.last_doc_source_hash = quick_hash(&new_source);
    project.update_raw_source(&path, new_source);
    project.sync_authoring_index();
    state.authoring_index.sync_project(project);
    state.left_dirty = true;
    state.canvas_dirty = true;
    state.inspector_dirty = true;
    state.diag_dirty = true;
    state.pending_field_seed = true;
}
