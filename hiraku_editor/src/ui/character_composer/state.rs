use crate::model::EditorProject;
use crate::model::character_doc::{
    ActorKind, CharacterDocument, CharacterMotionDoc, CharacterPartDoc, CharacterPreviewSinkHandle,
    PartBlendMode, PartMaskCoverage, PartMaskDoc, PartMaskKind, build_character_property_session,
};
use crate::model::universal_inspector::{PropertyPath, PropertySession};
use crate::ui::character_preview::CharacterPreviewState;
use bevy::prelude::*;
use hiraku_engine::authoring::{GltfAssetSummary, inspect_gltf_asset};
use hiraku_engine::toon::ToonConfig;

pub(super) const MAX_VISIBLE_COMPOSER_CHIPS: usize = 96;
pub(super) const MAX_QUICK_TEXTURE_CHIPS: usize = 12;

/// Disambiguates composer-triggered file picker flows that share `FileDialogPurpose::CharacterPreviewImport`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ComposerDialogAction {
    ImportGltfModel,
    ImportVideoMotionClip,
    ImportTransitionVideoClip,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CharRightMode {
    #[default]
    Layers,
    Composer,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CharComposerTab {
    #[default]
    Parts,
    Expressions,
    Motions,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PartSourceMode {
    #[default]
    Texture,
    Path,
}

impl PartSourceMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Texture => "Texture",
            Self::Path => "Path",
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            Self::Texture => Self::Path,
            Self::Path => Self::Texture,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PartMaskEditorMode {
    #[default]
    Off,
    Write,
    Read,
}

impl PartMaskEditorMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Write => "Write",
            Self::Read => "Read",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Off => Self::Write,
            Self::Write => Self::Read,
            Self::Read => Self::Off,
        }
    }

    pub fn as_kind(self) -> Option<PartMaskKind> {
        match self {
            Self::Off => None,
            Self::Write => Some(PartMaskKind::Write),
            Self::Read => Some(PartMaskKind::Read),
        }
    }
}

#[derive(Resource)]
pub struct CharacterComposerState {
    pub session: PropertySession,
    pub preview_sink: CharacterPreviewSinkHandle,
    pub scrub_in_progress: bool,
    pub(super) active_scrub_absent_path: Option<PropertyPath>,
    pub(super) active_scrub_shorthand_toon_field: Option<String>,

    pub right_mode: CharRightMode,
    pub composer_tab: CharComposerTab,
    pub new_char_open: bool,
    pub new_char_name: String,
    pub new_char_kind: ActorKind,
    pub pending_seed_new_char: bool,
    pub(crate) pending_dialog: Option<ComposerDialogAction>,

    pub loaded_char_id: Option<String>,
    pub loaded_char_rel: Option<String>,
    pub loaded_hson_generation: Option<u64>,
    pub doc: Option<CharacterDocument>,

    // Character metadata & base transform state
    pub char_name_input: String,
    pub pending_seed_char_name: bool,
    pub char_scale_val: f32,
    pub char_offset_val: [f32; 2],

    pub new_slot_name: String,
    pub pending_seed_slot: bool,

    pub editing_part_id: Option<String>,
    pub part_id: String,
    pub part_source_mode: PartSourceMode,
    pub part_texture: String,
    pub part_slot: String,
    pub part_offset_val: [f32; 2],
    pub part_scale_val: f32,
    pub part_pivot_val: [f32; 2],
    pub part_layer_val: f32,
    pub part_blend: PartBlendMode,
    pub part_color_rgba: [u8; 4],
    pub part_rect_enabled: bool,
    pub part_rect_val: [f32; 4],
    pub part_mask_mode: PartMaskEditorMode,
    pub part_mask_ref_val: u8,
    pub part_mask_visible: Option<bool>,
    pub part_mask_coverage: Option<PartMaskCoverage>,
    pub pending_seed_part: bool,

    pub parts_search: String,
    pub parts_slot_filter: Option<String>,

    pub new_expr_name: String,
    pub pending_seed_expr: bool,
    pub selected_expr: Option<String>,
    pub expr_rename_input: String,
    pub pending_seed_expr_rename: bool,
    pub exprs_search: String,
    pub expr_members_search: String,
    pub expr_parts_slot_filter: Option<String>,

    // Shared Motions & Transitions form state
    pub default_fade_val: Option<u32>,
    pub editing_motion_id: Option<String>,
    pub motion_id: String,
    pub motion_clip: String,
    pub motion_looped: bool,
    pub motion_speed_val: f32,
    pub motion_layout: Option<String>,
    pub pending_seed_motion: bool,

    pub trans_from: String,
    pub trans_to: String,
    pub trans_clip: String,
    pub trans_entry_fade_val: Option<u32>,
    pub trans_exit_fade_val: Option<u32>,
    pub pending_seed_transition: bool,

    // Video Poses form state
    pub video_pose_name: String,
    pub video_pose_clip: String,
    pub video_pose_motion: String,
    pub pending_seed_video_pose: bool,

    // 3D glTF Model, Camera & Morph Poses form state
    // (Note: `gltf_cam_*` Strings are mirrored alongside `PetalsScalarInput` values for 100%
    // compatibility with `character_preview::canvas::resolve_live_preview_doc`!)
    pub gltf_model_input: String,
    pub pending_seed_gltf_model: bool,
    pub gltf_cam_dist: String,
    pub gltf_cam_fov: String,
    pub gltf_cam_look_x: String,
    pub gltf_cam_look_y: String,
    pub gltf_cam_look_z: String,
    pub gltf_cam_off_x: String,
    pub gltf_cam_off_y: String,
    pub gltf_cam_res_w: String,
    pub gltf_cam_res_h: String,
    pub gltf_cam_light: String,
    pub gltf_toon_outline_val: f32,
    pub gltf_toon_softness_val: f32,
    pub gltf_toon_shade_rgb: [f32; 3],
    pub gltf_toon_outline_rgb: [f32; 3],
    pub gltf_last_toon_config: ToonConfig,
    pub gltf_summary: Option<GltfAssetSummary>,
    pub gltf_summary_error: Option<String>,
    pub gltf_summary_for_model: Option<String>,
    pub gltf_new_pose_name: String,
    pub pending_seed_gltf_pose: bool,
    pub gltf_selected_pose: Option<String>,
    pub gltf_morph_search: String,

    pub ui_dirty: bool,
    pub controls_dirty: bool,
    pub list_rebuild_deferred: bool,
    pub last_project_rev: u64,
}

impl Default for CharacterComposerState {
    fn default() -> Self {
        let (session, preview_sink) = build_character_property_session();
        let default_toon = ToonConfig::default();
        Self {
            session,
            preview_sink,
            scrub_in_progress: false,
            active_scrub_absent_path: None,
            active_scrub_shorthand_toon_field: None,
            right_mode: CharRightMode::Layers,
            composer_tab: CharComposerTab::Parts,
            new_char_open: false,
            new_char_name: String::new(),
            new_char_kind: ActorKind::Layered2d,
            pending_seed_new_char: false,
            pending_dialog: None,
            loaded_char_id: None,
            loaded_char_rel: None,
            loaded_hson_generation: None,
            doc: None,
            char_name_input: String::new(),
            pending_seed_char_name: false,
            char_scale_val: 1.0,
            char_offset_val: [0.0, 0.0],
            new_slot_name: String::new(),
            pending_seed_slot: false,
            editing_part_id: None,
            part_id: String::new(),
            part_source_mode: PartSourceMode::Texture,
            part_texture: String::new(),
            part_slot: "body".to_string(),
            part_offset_val: [0.0, 0.0],
            part_scale_val: 1.0,
            part_pivot_val: [0.0, 0.0],
            part_layer_val: 0.0,
            part_blend: PartBlendMode::Normal,
            part_color_rgba: [255, 255, 255, 255],
            part_rect_enabled: false,
            part_rect_val: [0.0, 0.0, 0.0, 0.0],
            part_mask_mode: PartMaskEditorMode::Off,
            part_mask_ref_val: 1,
            part_mask_visible: None,
            part_mask_coverage: None,
            pending_seed_part: false,
            parts_search: String::new(),
            parts_slot_filter: None,
            new_expr_name: String::new(),
            pending_seed_expr: false,
            selected_expr: None,
            expr_rename_input: String::new(),
            pending_seed_expr_rename: false,
            exprs_search: String::new(),
            expr_members_search: String::new(),
            expr_parts_slot_filter: None,
            default_fade_val: None,
            editing_motion_id: None,
            motion_id: String::new(),
            motion_clip: String::new(),
            motion_looped: true,
            motion_speed_val: 1.0,
            motion_layout: None,
            pending_seed_motion: false,
            trans_from: "*".to_string(),
            trans_to: String::new(),
            trans_clip: String::new(),
            trans_entry_fade_val: None,
            trans_exit_fade_val: None,
            pending_seed_transition: false,
            video_pose_name: String::new(),
            video_pose_clip: String::new(),
            video_pose_motion: String::new(),
            pending_seed_video_pose: false,
            gltf_model_input: String::new(),
            pending_seed_gltf_model: false,
            gltf_cam_dist: "2.2".to_string(),
            gltf_cam_fov: "35".to_string(),
            gltf_cam_look_x: "0".to_string(),
            gltf_cam_look_y: "1".to_string(),
            gltf_cam_look_z: "0".to_string(),
            gltf_cam_off_x: "0".to_string(),
            gltf_cam_off_y: "0".to_string(),
            gltf_cam_res_w: "1024".to_string(),
            gltf_cam_res_h: "1024".to_string(),
            gltf_cam_light: "1".to_string(),
            gltf_toon_outline_val: default_toon.outline_width,
            gltf_toon_softness_val: default_toon.softness,
            gltf_toon_shade_rgb: default_toon.shade_color,
            gltf_toon_outline_rgb: default_toon.outline_color,
            gltf_last_toon_config: default_toon,
            gltf_summary: None,
            gltf_summary_error: None,
            gltf_summary_for_model: None,
            gltf_new_pose_name: String::new(),
            pending_seed_gltf_pose: false,
            gltf_selected_pose: None,
            gltf_morph_search: String::new(),
            ui_dirty: true,
            controls_dirty: true,
            list_rebuild_deferred: false,
            last_project_rev: u64::MAX,
        }
    }
}

impl CharacterComposerState {
    pub(super) fn reset_part_form(&mut self, default_slot: String) {
        self.editing_part_id = None;
        self.part_id.clear();
        self.part_source_mode = PartSourceMode::Texture;
        self.part_texture.clear();
        self.part_slot = default_slot;
        self.part_offset_val = [0.0, 0.0];
        self.part_scale_val = 1.0;
        self.part_pivot_val = [0.0, 0.0];
        self.part_layer_val = 0.0;
        self.part_blend = PartBlendMode::Normal;
        self.part_color_rgba = [255, 255, 255, 255];
        self.part_rect_enabled = false;
        self.part_rect_val = [0.0, 0.0, 0.0, 0.0];
        self.part_mask_mode = PartMaskEditorMode::Off;
        self.part_mask_ref_val = 1;
        self.part_mask_visible = None;
        self.part_mask_coverage = None;
        self.pending_seed_part = true;
        self.controls_dirty = true;
    }

    pub fn load_part_into_form(&mut self, id: &str, part: &CharacterPartDoc) {
        self.editing_part_id = Some(id.to_string());
        self.part_id = id.to_string();
        if let Some(ref tex) = part.texture {
            self.part_source_mode = PartSourceMode::Texture;
            self.part_texture = tex.clone();
        } else if let Some(ref path) = part.path {
            self.part_source_mode = PartSourceMode::Path;
            self.part_texture = path.clone();
        } else {
            self.part_source_mode = PartSourceMode::Texture;
            self.part_texture.clear();
        }
        self.part_slot = part.slot.clone().unwrap_or_default();
        self.part_offset_val = part.offset;
        self.part_scale_val = part.scale;
        self.part_pivot_val = part.pivot;
        self.part_layer_val = part.layer;
        self.part_blend = part.blend;
        self.part_color_rgba = part.color;
        if let Some(r) = part.rect {
            self.part_rect_enabled = true;
            self.part_rect_val = r;
        } else {
            self.part_rect_enabled = false;
            self.part_rect_val = [0.0, 0.0, 0.0, 0.0];
        }
        if let Some(m) = part.mask {
            self.part_mask_mode = match m.kind {
                PartMaskKind::Write => PartMaskEditorMode::Write,
                PartMaskKind::Read => PartMaskEditorMode::Read,
            };
            self.part_mask_ref_val = m.reference;
            self.part_mask_visible = m.visible;
            self.part_mask_coverage = m.coverage;
        } else {
            self.part_mask_mode = PartMaskEditorMode::Off;
            self.part_mask_ref_val = 1;
            self.part_mask_visible = None;
            self.part_mask_coverage = None;
        }
        self.pending_seed_part = true;
        self.controls_dirty = true;
    }

    pub(super) fn build_part_mask_from_form(&self) -> Option<PartMaskDoc> {
        let kind = self.part_mask_mode.as_kind()?;
        Some(PartMaskDoc {
            kind,
            reference: self.part_mask_ref_val,
            visible: self.part_mask_visible,
            coverage: self.part_mask_coverage,
        })
    }

    pub(super) fn reset_motion_form(&mut self) {
        self.editing_motion_id = None;
        self.motion_id.clear();
        self.motion_clip.clear();
        self.motion_looped = true;
        self.motion_speed_val = 1.0;
        self.motion_layout = None;
        self.pending_seed_motion = true;
        self.controls_dirty = true;
    }

    pub fn load_motion_into_form(&mut self, id: &str, motion: &CharacterMotionDoc) {
        self.editing_motion_id = Some(id.to_string());
        self.motion_id = id.to_string();
        self.motion_clip = motion.clip.clone();
        self.motion_looped = motion.looped;
        self.motion_speed_val = motion.speed;
        self.motion_layout = motion.layout.clone();
        self.pending_seed_motion = true;
        self.controls_dirty = true;
    }

    pub(super) fn sync_scalar_mirrors_from_doc(&mut self) {
        let Some(doc) = self.doc.as_ref() else {
            return;
        };
        self.char_name_input = doc.name.clone();
        self.char_scale_val = match doc.kind {
            ActorKind::Video => doc.video.scale,
            ActorKind::Gltf => doc.gltf.scale,
            ActorKind::Layered2d => doc.scale,
        };
        self.char_offset_val = match doc.kind {
            ActorKind::Video => doc.video.offset,
            ActorKind::Gltf => doc.gltf.offset,
            ActorKind::Layered2d => doc.offset,
        };
        self.default_fade_val = doc.default_fade_ms;

        let cam = &doc.gltf.camera;
        self.gltf_cam_dist = format!("{}", cam.distance);
        self.gltf_cam_fov = format!("{}", cam.fov_deg);
        self.gltf_cam_look_x = format!("{}", cam.look_at[0]);
        self.gltf_cam_look_y = format!("{}", cam.look_at[1]);
        self.gltf_cam_look_z = format!("{}", cam.look_at[2]);
        self.gltf_cam_off_x = format!("{}", cam.offset[0]);
        self.gltf_cam_off_y = format!("{}", cam.offset[1]);
        self.gltf_cam_res_w = cam.resolution[0].to_string();
        self.gltf_cam_res_h = cam.resolution[1].to_string();
        self.gltf_cam_light = format!("{}", cam.light_intensity);

        if let Some(toon_cfg) = doc.gltf.shading.toon_config().cloned() {
            self.gltf_toon_outline_val = toon_cfg.outline_width;
            self.gltf_toon_softness_val = toon_cfg.softness;
            self.gltf_toon_shade_rgb = toon_cfg.shade_color;
            self.gltf_toon_outline_rgb = toon_cfg.outline_color;
            self.gltf_last_toon_config = toon_cfg;
        }

        if let Some(edit_pid) = self.editing_part_id.clone() {
            if let Some(part) = doc.parts.get(&edit_pid).cloned() {
                self.part_offset_val = part.offset;
                self.part_scale_val = part.scale;
                self.part_pivot_val = part.pivot;
                self.part_layer_val = part.layer;
                self.part_blend = part.blend;
                self.part_color_rgba = part.color;
                if let Some(r) = part.rect {
                    self.part_rect_enabled = true;
                    self.part_rect_val = r;
                } else {
                    self.part_rect_enabled = false;
                }
                if let Some(m) = part.mask {
                    self.part_mask_mode = match m.kind {
                        PartMaskKind::Write => PartMaskEditorMode::Write,
                        PartMaskKind::Read => PartMaskEditorMode::Read,
                    };
                    self.part_mask_ref_val = m.reference;
                    self.part_mask_visible = m.visible;
                    self.part_mask_coverage = m.coverage;
                } else {
                    self.part_mask_mode = PartMaskEditorMode::Off;
                }
            } else {
                self.editing_part_id = None;
            }
        }

        if let Some(ref mid) = self.editing_motion_id
            && let Some(m) = doc.motions.get(mid)
        {
            self.motion_speed_val = m.speed;
            self.motion_looped = m.looped;
            self.motion_layout = m.layout.clone();
        }

        self.controls_dirty = true;
    }

    pub(super) fn sync_mode_forms_from_doc(&mut self, project: &EditorProject) {
        self.sync_scalar_mirrors_from_doc();
        let Some(doc) = self.doc.as_ref() else {
            return;
        };
        self.pending_seed_char_name = true;
        self.gltf_model_input = doc.gltf.model.clone();
        self.pending_seed_gltf_model = true;

        let doc_kind = doc.kind;
        self.gltf_selected_pose = doc.gltf.poses.keys().next().cloned();
        self.reset_motion_form();
        self.trans_from = "*".to_string();
        self.trans_to.clear();
        self.trans_clip.clear();
        self.trans_entry_fade_val = None;
        self.trans_exit_fade_val = None;
        self.pending_seed_transition = true;

        self.video_pose_name.clear();
        self.video_pose_clip.clear();
        self.video_pose_motion.clear();
        self.pending_seed_video_pose = true;

        if doc_kind == ActorKind::Video && self.composer_tab == CharComposerTab::Parts {
            self.composer_tab = CharComposerTab::Motions;
        }
        self.inspect_active_gltf_model(project, false);
        self.controls_dirty = true;
    }

    pub(super) fn inspect_active_gltf_model(&mut self, project: &EditorProject, force: bool) {
        let model_rel = self
            .doc
            .as_ref()
            .filter(|d| d.kind == ActorKind::Gltf)
            .map(|d| d.gltf.model.trim().to_string())
            .filter(|s| !s.is_empty());

        let Some(rel) = model_rel else {
            self.gltf_summary = None;
            self.gltf_summary_error = None;
            self.gltf_summary_for_model = None;
            return;
        };

        if !force && self.gltf_summary_for_model.as_deref() == Some(rel.as_str()) {
            return;
        }
        self.gltf_summary_for_model = Some(rel.clone());
        let path = project.root.join(&rel);
        match std::fs::read(&path) {
            Ok(bytes) => match inspect_gltf_asset(&bytes) {
                Ok(summary) => {
                    self.gltf_summary = Some(summary);
                    self.gltf_summary_error = None;
                }
                Err(err) => {
                    self.gltf_summary = None;
                    self.gltf_summary_error = Some(err);
                }
            },
            Err(err) => {
                self.gltf_summary = None;
                self.gltf_summary_error = Some(format!("Cannot read `{rel}`: {err}"));
            }
        }
    }

    pub(crate) fn apply_imported_gltf_model(
        &mut self,
        project: &mut EditorProject,
        preview: &mut CharacterPreviewState,
        rel_path: String,
    ) {
        self.gltf_model_input = rel_path.clone();
        self.pending_seed_gltf_model = true;
        let _ = self.edit_character_kind(project, Some(preview), ActorKind::Gltf);
        let _ = self.commit_gltf_model_path(project, Some(preview), &rel_path);
        self.inspect_active_gltf_model(project, true);
    }

    pub(crate) fn apply_imported_video_clip(&mut self, rel_path: String, for_transition: bool) {
        if for_transition {
            self.trans_clip = rel_path;
            self.pending_seed_transition = true;
        } else {
            if self.motion_id.trim().is_empty() {
                let stem = std::path::Path::new(&rel_path)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("idle")
                    .to_string();
                self.motion_id = stem;
            }
            self.motion_clip = rel_path;
            self.pending_seed_motion = true;
        }
        self.ui_dirty = true;
        self.controls_dirty = true;
    }

    pub fn load_for_character(&mut self, project: &EditorProject, char_id: &str) {
        self.scrub_in_progress = false;
        self.active_scrub_absent_path = None;
        self.active_scrub_shorthand_toon_field = None;
        if let Some(rel) = CharacterDocument::find_character_file_in_project(project, char_id)
            && let Ok(text) = project.read_hson_text(&rel)
            && let Ok(doc) = CharacterDocument::parse(&text)
        {
            let first_slot = doc
                .slots
                .first()
                .cloned()
                .unwrap_or_else(|| "body".to_string());
            let first_expr = doc.expressions.keys().next().cloned();
            let first_part = doc
                .parts
                .iter()
                .next()
                .map(|(k, v)| (k.clone(), v.clone()));
            self.loaded_char_id = Some(doc.name.clone());
            self.loaded_char_rel = Some(rel.clone());
            self.loaded_hson_generation = project
                .hson_document(&rel)
                .map(|hdoc| hdoc.source_generation);
            if let Some((pid, part)) = first_part {
                self.load_part_into_form(&pid, &part);
            } else {
                self.reset_part_form(first_slot);
            }
            self.parts_slot_filter = None;
            self.expr_parts_slot_filter = None;
            self.selected_expr = first_expr.clone();
            self.expr_rename_input = first_expr.unwrap_or_default();
            self.pending_seed_expr_rename = true;
            self.doc = Some(doc);
            self.sync_mode_forms_from_doc(project);
            self.session.bump_form_generation();
            self.ui_dirty = true;
            self.controls_dirty = true;
            return;
        }
        self.loaded_char_id = Some(char_id.to_string());
        self.loaded_char_rel = None;
        self.loaded_hson_generation = None;
        self.doc = None;
        self.editing_part_id = None;
        self.selected_expr = None;
        self.expr_rename_input.clear();
        self.pending_seed_expr_rename = true;
        self.gltf_summary = None;
        self.gltf_summary_error = None;
        self.gltf_summary_for_model = None;
        self.gltf_selected_pose = None;
        self.ui_dirty = true;
        self.controls_dirty = true;
    }

    /// Re-synchronizes `self.doc` and mounted controls whenever `EditorProject`'s in-memory
    /// `.char.hson` working copy changes externally (e.g. via `Cmd+Z` Undo, `Cmd+Shift+Z` Redo,
    /// or `ScriptEditorState` typing!).
    pub fn sync_from_project_working_copy(
        &mut self,
        project: &EditorProject,
        preview: Option<&mut CharacterPreviewState>,
    ) -> bool {
        let Some(rel) = self.loaded_char_rel.clone() else {
            return false;
        };
        let current_gen = project
            .hson_document(&rel)
            .map(|hdoc| hdoc.source_generation);
        if current_gen == self.loaded_hson_generation && self.doc.is_some() {
            return false;
        }
        let Ok(text) = project.read_hson_text(&rel) else {
            return false;
        };
        let Ok(parsed) = CharacterDocument::parse(&text) else {
            return false;
        };
        let prev_name = self.loaded_char_id.clone();
        let next_name = parsed.name.clone();
        self.loaded_hson_generation = current_gen;
        self.loaded_char_id = Some(next_name.clone());
        self.doc = Some(parsed);
        self.sync_scalar_mirrors_from_doc();
        self.pending_seed_char_name = true;
        self.pending_seed_part = true;
        self.ui_dirty = true;
        self.controls_dirty = true;
        if let Some(prev) = preview {
            if prev.selected_character == prev_name {
                prev.selected_character = Some(next_name);
            }
            prev.reload_catalog_keep_images();
        }
        true
    }

    /// Captures the active preview pose stack as a new composed expression in the active character
    /// via lossless `HsonSourceBackend` patching (1 Undo step, 0 `to_hson()`, 0 premature disk writes).
    pub(crate) fn save_pose_stack_as_expression(
        &mut self,
        project: &mut EditorProject,
        preview: &mut CharacterPreviewState,
    ) {
        if self.doc.is_none()
            && let Some(cid) = preview.selected_character.clone()
        {
            self.load_for_character(project, &cid);
        }
        if preview.selected_poses.is_empty() {
            project
                .log_warn("Stack at least one pose in the preview before saving as an expression");
            return;
        }
        let target_name = self.new_expr_name.clone();
        let stack = preview.selected_poses.clone();
        match self.commit_pose_stack_as_expression(project, Some(preview), &target_name, &stack) {
            Ok(created) => {
                self.new_expr_name.clear();
                self.pending_seed_expr = true;
                self.selected_expr = Some(created.clone());
                self.expr_rename_input = created.clone();
                self.pending_seed_expr_rename = true;
                self.right_mode = CharRightMode::Composer;
                self.composer_tab = CharComposerTab::Expressions;
                preview.selected_poses = vec![created];
                self.ui_dirty = true;
                self.controls_dirty = true;
            }
            Err(err) => {
                project.log_warn(format!("Save pose stack failed: {err}"));
            }
        }
    }
}
