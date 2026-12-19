use crate::model::EditorProject;
use crate::model::character_doc::{
    ActorKind, CharacterDocument, CharacterMotionDoc, CharacterPartDoc, PartBlendMode,
    PartMaskCoverage, PartMaskDoc, PartMaskKind,
};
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
    pub right_mode: CharRightMode,
    pub composer_tab: CharComposerTab,
    pub new_char_open: bool,
    pub new_char_name: String,
    pub new_char_kind: ActorKind,
    pub pending_seed_new_char: bool,
    pub(crate) pending_dialog: Option<ComposerDialogAction>,

    pub loaded_char_id: Option<String>,
    pub loaded_char_rel: Option<String>,
    pub doc: Option<CharacterDocument>,

    pub new_slot_name: String,
    pub pending_seed_slot: bool,

    pub editing_part_id: Option<String>,
    pub part_id: String,
    pub part_source_mode: PartSourceMode,
    pub part_texture: String,
    pub part_slot: String,
    pub part_offset_x: String,
    pub part_offset_y: String,
    pub part_layer: String,
    pub part_blend: PartBlendMode,
    pub part_color_r: String,
    pub part_color_g: String,
    pub part_color_b: String,
    pub part_color_a: String,
    pub part_rect_enabled: bool,
    pub part_rect_x: String,
    pub part_rect_y: String,
    pub part_rect_w: String,
    pub part_rect_h: String,
    pub part_mask_mode: PartMaskEditorMode,
    pub part_mask_ref: String,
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
    pub default_fade_input: String,
    pub pending_seed_fade: bool,
    pub editing_motion_id: Option<String>,
    pub motion_id: String,
    pub motion_clip: String,
    pub motion_looped: bool,
    pub motion_speed: String,
    pub motion_layout: Option<String>,
    pub pending_seed_motion: bool,

    pub trans_from: String,
    pub trans_to: String,
    pub trans_clip: String,
    pub trans_entry_fade: String,
    pub trans_exit_fade: String,
    pub pending_seed_transition: bool,

    // Video Poses form state
    pub video_pose_name: String,
    pub video_pose_clip: String,
    pub video_pose_motion: String,
    pub pending_seed_video_pose: bool,

    // 3D glTF Model, Camera & Morph Poses form state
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
    pub pending_seed_gltf_cam: bool,
    pub gltf_toon_outline: String,
    pub gltf_toon_softness: String,
    pub gltf_last_toon_config: ToonConfig,
    pub pending_seed_gltf_shading: bool,
    pub gltf_summary: Option<GltfAssetSummary>,
    pub gltf_summary_error: Option<String>,
    pub gltf_summary_for_model: Option<String>,
    pub gltf_new_pose_name: String,
    pub pending_seed_gltf_pose: bool,
    pub gltf_selected_pose: Option<String>,
    pub gltf_morph_search: String,

    pub ui_dirty: bool,
    pub last_project_rev: u64,
}

impl Default for CharacterComposerState {
    fn default() -> Self {
        Self {
            right_mode: CharRightMode::Layers,
            composer_tab: CharComposerTab::Parts,
            new_char_open: false,
            new_char_name: String::new(),
            new_char_kind: ActorKind::Layered2d,
            pending_seed_new_char: false,
            pending_dialog: None,
            loaded_char_id: None,
            loaded_char_rel: None,
            doc: None,
            new_slot_name: String::new(),
            pending_seed_slot: false,
            editing_part_id: None,
            part_id: String::new(),
            part_source_mode: PartSourceMode::Texture,
            part_texture: String::new(),
            part_slot: "body".to_string(),
            part_offset_x: "0".to_string(),
            part_offset_y: "0".to_string(),
            part_layer: "0".to_string(),
            part_blend: PartBlendMode::Normal,
            part_color_r: "255".to_string(),
            part_color_g: "255".to_string(),
            part_color_b: "255".to_string(),
            part_color_a: "255".to_string(),
            part_rect_enabled: false,
            part_rect_x: "0".to_string(),
            part_rect_y: "0".to_string(),
            part_rect_w: "0".to_string(),
            part_rect_h: "0".to_string(),
            part_mask_mode: PartMaskEditorMode::Off,
            part_mask_ref: "1".to_string(),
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
            default_fade_input: String::new(),
            pending_seed_fade: false,
            editing_motion_id: None,
            motion_id: String::new(),
            motion_clip: String::new(),
            motion_looped: true,
            motion_speed: "1".to_string(),
            motion_layout: None,
            pending_seed_motion: false,
            trans_from: "*".to_string(),
            trans_to: String::new(),
            trans_clip: String::new(),
            trans_entry_fade: String::new(),
            trans_exit_fade: String::new(),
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
            pending_seed_gltf_cam: false,
            gltf_toon_outline: "1.25".to_string(),
            gltf_toon_softness: "0.04".to_string(),
            gltf_last_toon_config: ToonConfig::default(),
            pending_seed_gltf_shading: false,
            gltf_summary: None,
            gltf_summary_error: None,
            gltf_summary_for_model: None,
            gltf_new_pose_name: String::new(),
            pending_seed_gltf_pose: false,
            gltf_selected_pose: None,
            gltf_morph_search: String::new(),
            ui_dirty: true,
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
        self.part_offset_x = "0".to_string();
        self.part_offset_y = "0".to_string();
        self.part_layer = "0".to_string();
        self.part_blend = PartBlendMode::Normal;
        self.part_color_r = "255".to_string();
        self.part_color_g = "255".to_string();
        self.part_color_b = "255".to_string();
        self.part_color_a = "255".to_string();
        self.part_rect_enabled = false;
        self.part_rect_x = "0".to_string();
        self.part_rect_y = "0".to_string();
        self.part_rect_w = "0".to_string();
        self.part_rect_h = "0".to_string();
        self.part_mask_mode = PartMaskEditorMode::Off;
        self.part_mask_ref = "1".to_string();
        self.part_mask_visible = None;
        self.part_mask_coverage = None;
        self.pending_seed_part = true;
    }

    pub(super) fn load_part_into_form(&mut self, id: &str, part: &CharacterPartDoc) {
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
        self.part_offset_x = format!("{}", part.offset[0]);
        self.part_offset_y = format!("{}", part.offset[1]);
        self.part_layer = format!("{}", part.layer);
        self.part_blend = part.blend;
        self.part_color_r = part.color[0].to_string();
        self.part_color_g = part.color[1].to_string();
        self.part_color_b = part.color[2].to_string();
        self.part_color_a = part.color[3].to_string();
        if let Some(r) = part.rect {
            self.part_rect_enabled = true;
            self.part_rect_x = format!("{}", r[0]);
            self.part_rect_y = format!("{}", r[1]);
            self.part_rect_w = format!("{}", r[2]);
            self.part_rect_h = format!("{}", r[3]);
        } else {
            self.part_rect_enabled = false;
            self.part_rect_x = "0".to_string();
            self.part_rect_y = "0".to_string();
            self.part_rect_w = "0".to_string();
            self.part_rect_h = "0".to_string();
        }
        if let Some(m) = part.mask {
            self.part_mask_mode = match m.kind {
                PartMaskKind::Write => PartMaskEditorMode::Write,
                PartMaskKind::Read => PartMaskEditorMode::Read,
            };
            self.part_mask_ref = m.reference.to_string();
            self.part_mask_visible = m.visible;
            self.part_mask_coverage = m.coverage;
        } else {
            self.part_mask_mode = PartMaskEditorMode::Off;
            self.part_mask_ref = "1".to_string();
            self.part_mask_visible = None;
            self.part_mask_coverage = None;
        }
        self.pending_seed_part = true;
    }

    pub(super) fn build_part_mask_from_form(&self) -> Option<PartMaskDoc> {
        let kind = self.part_mask_mode.as_kind()?;
        let reference = self.part_mask_ref.trim().parse::<u8>().unwrap_or(1);
        Some(PartMaskDoc {
            kind,
            reference,
            visible: self.part_mask_visible,
            coverage: self.part_mask_coverage,
        })
    }

    pub(super) fn reset_motion_form(&mut self) {
        self.editing_motion_id = None;
        self.motion_id.clear();
        self.motion_clip.clear();
        self.motion_looped = true;
        self.motion_speed = "1".to_string();
        self.motion_layout = None;
        self.pending_seed_motion = true;
    }

    pub(super) fn load_motion_into_form(&mut self, id: &str, motion: &CharacterMotionDoc) {
        self.editing_motion_id = Some(id.to_string());
        self.motion_id = id.to_string();
        self.motion_clip = motion.clip.clone();
        self.motion_looped = motion.looped;
        self.motion_speed = format!("{}", motion.speed);
        self.motion_layout = motion.layout.clone();
        self.pending_seed_motion = true;
    }

    pub(super) fn sync_mode_forms_from_doc(&mut self, project: &EditorProject) {
        let Some(doc) = self.doc.as_ref() else {
            return;
        };
        self.default_fade_input = doc
            .default_fade_ms
            .map(|ms| ms.to_string())
            .unwrap_or_default();
        self.pending_seed_fade = true;

        self.gltf_model_input = doc.gltf.model.clone();
        self.pending_seed_gltf_model = true;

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
        self.pending_seed_gltf_cam = true;

        let toon_cfg = doc
            .gltf
            .shading
            .toon_config()
            .cloned()
            .unwrap_or_default();
        self.gltf_toon_outline = format!("{}", toon_cfg.outline_width);
        self.gltf_toon_softness = format!("{}", toon_cfg.softness);
        self.gltf_last_toon_config = toon_cfg;
        self.pending_seed_gltf_shading = true;

        let doc_kind = doc.kind;
        self.gltf_selected_pose = doc.gltf.poses.keys().next().cloned();
        self.reset_motion_form();
        self.trans_from = "*".to_string();
        self.trans_to.clear();
        self.trans_clip.clear();
        self.trans_entry_fade.clear();
        self.trans_exit_fade.clear();
        self.pending_seed_transition = true;

        self.video_pose_name.clear();
        self.video_pose_clip.clear();
        self.video_pose_motion.clear();
        self.pending_seed_video_pose = true;

        if doc_kind == ActorKind::Video && self.composer_tab == CharComposerTab::Parts {
            self.composer_tab = CharComposerTab::Motions;
        }
        self.inspect_active_gltf_model(project, false);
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
        if let Some(doc) = self.doc.as_mut() {
            doc.kind = ActorKind::Gltf;
            doc.gltf.model = rel_path.clone();
            self.gltf_model_input = rel_path.clone();
            self.pending_seed_gltf_model = true;
            self.inspect_active_gltf_model(project, true);
            self.save_and_refresh(
                project,
                preview,
                format!("Bound 3D glTF model `{rel_path}`"),
            );
        }
    }

    pub(crate) fn apply_imported_video_clip(
        &mut self,
        rel_path: String,
        for_transition: bool,
    ) {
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
    }

    pub(super) fn load_for_character(&mut self, project: &EditorProject, char_id: &str) {
        if let Some(rel) = CharacterDocument::find_character_file(&project.root, char_id)
            && let Ok(text) = std::fs::read_to_string(project.root.join(&rel))
            && let Ok(doc) = CharacterDocument::parse(&text)
        {
            let first_slot = doc
                .slots
                .first()
                .cloned()
                .unwrap_or_else(|| "body".to_string());
            let first_expr = doc.expressions.keys().next().cloned();
            self.loaded_char_id = Some(char_id.to_string());
            self.loaded_char_rel = Some(rel);
            self.reset_part_form(first_slot);
            self.parts_slot_filter = None;
            self.expr_parts_slot_filter = None;
            self.selected_expr = first_expr.clone();
            self.expr_rename_input = first_expr.unwrap_or_default();
            self.pending_seed_expr_rename = true;
            self.doc = Some(doc);
            self.sync_mode_forms_from_doc(project);
            self.ui_dirty = true;
            return;
        }
        self.loaded_char_id = Some(char_id.to_string());
        self.loaded_char_rel = None;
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
    }

    pub(super) fn save_and_refresh(
        &mut self,
        project: &mut EditorProject,
        preview: &mut CharacterPreviewState,
        log_msg: impl Into<String>,
    ) {
        let Some(doc) = self.doc.as_ref() else {
            return;
        };
        match doc.save_to_project(&project.root, self.loaded_char_rel.as_deref()) {
            Ok(rel) => {
                self.loaded_char_rel = Some(rel.clone());
                self.loaded_char_id = Some(doc.name.clone());
                if let Err(warn) = doc.validate_in_project(&project.root) {
                    project.log_warn(format!("Character validation note: {warn}"));
                }
                project.refresh_single_character(&rel);
                preview.reload_catalog_keep_images();
                project.log_info(log_msg);
                self.ui_dirty = true;
            }
            Err(err) => {
                project.log_error(format!("Character save failed: {err}"));
            }
        }
    }

    /// Captures the active preview pose stack as a new composed expression in the active character.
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
            project.log_warn("Stack at least one pose in the preview before saving as an expression");
            return;
        }
        let target_name = self.new_expr_name.clone();
        let stack = preview.selected_poses.clone();
        let result = self
            .doc
            .as_mut()
            .ok_or_else(|| "no character document loaded".to_string())
            .and_then(|doc| doc.create_expression_from_pose_stack(&target_name, &stack));
        match result {
            Ok(created) => {
                self.new_expr_name.clear();
                self.pending_seed_expr = true;
                self.selected_expr = Some(created.clone());
                self.expr_rename_input = created.clone();
                self.pending_seed_expr_rename = true;
                self.right_mode = CharRightMode::Composer;
                self.composer_tab = CharComposerTab::Expressions;
                preview.selected_poses = vec![created.clone()];
                self.save_and_refresh(
                    project,
                    preview,
                    format!("Saved pose stack as expression `{created}`"),
                );
            }
            Err(err) => {
                project.log_warn(format!("Save pose stack failed: {err}"));
            }
        }
    }
}
