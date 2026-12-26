//! Lossless `PropertySession` + `HsonSourceBackend` mutation engine for [`CharacterComposerState`].
//!
//! Guarantees (Astra Architecture Review §7.5, §7.7, §8, §12 Phase 4, §13):
//! - **Zero destructive `to_hson()` overwrites** on existing `*.char.hson` files (`to_hson()` is
//!   used strictly when scaffolding a brand-new character file from scratch).
//! - **100% trivia & extension preservation**: `//` and `/* */` comments, CRLF line endings,
//!   indentation, tuple vs list delimiters, symbol vs string enum spellings, camelCase vs
//!   snake_case key aliases, and unknown custom fields survive every edit byte-for-byte.
//! - **Commit vs Save separation**:
//!   - `committed: false` (60Hz drag/color scrub) -> `PropertySession::scrub_preview` updates
//!     `EditorProject::hson_documents` + `psd_overlay` + `CharacterPreviewSink` + live canvas
//!     preview with **0** Undo stack pushes or evictions and **0** disk writes.
//!   - `Escape` / `PointerCancel` -> `PropertySession::cancel_scrub` restores pre-scrub source
//!     and dirty state with **0** Undo eviction even at full 80-entry capacity.
//!   - `committed: true` -> `PropertySession::commit` pushes **1** atomic `Cmd+Z` Undo step onto
//!     `EditorProject::hson_documents` without touching disk.
//!   - Explicit Save (`save_character_to_disk` or `project.save_all_dirty()`) -> flushes dirty
//!     `.char.hson` working copy verbatim to disk without re-serializing via `to_hson()`.

use hiraku_engine::toon::GltfShadingConfig;
use hiraku_schema::{NumericLiteral, PropertyLiteral, PropertySchema, PropertySubType, StructSchemaRef, ValueDomain};
use hiraku_script::hson;

use crate::model::EditorProject;
use crate::model::character_doc::{
    ActorKind, CharacterBatchOp, CharacterDocument, CharacterExpressionDoc, CharacterMotionDoc,
    CharacterPartDoc, CharacterTransitionDoc, PartBlendMode, apply_character_hson_ops_to_source,
    char_bool_prop_schema, char_default_fade_schema,
    char_kind_schema, char_name_schema, char_offset_schema, char_scale_schema,
    char_string_list_schema, char_string_prop_schema, character_property_address,
    duplicate_character_map_entry_in_hson, ensure_gltf_toon_table_in_hson,
    enum_write_preserving_style, format_new_expression_entry_hson, format_new_motion_entry_hson,
    format_new_part_entry_hson, gltf_cam_dist_schema, gltf_cam_fov_schema, gltf_cam_light_schema,
    gltf_cam_look_at_schema, gltf_cam_offset_schema, gltf_cam_resolution_schema,
    gltf_morph_weight_schema, gltf_toon_outline_width_schema, gltf_toon_rgb_color_schema,
    gltf_toon_shading_record_schema, gltf_toon_softness_schema, is_character_hson_path_present,
    motion_speed_schema,
    part_blend_schema, part_color_schema, part_field_path, part_layer_schema, part_mask_ref_schema,
    part_offset_schema, part_pivot_schema, part_rect_schema, part_scale_schema,
    prefers_camel_case_hson, remove_character_expression_in_hson, remove_character_part_in_hson,
    rename_character_expression_in_hson, rename_character_part_in_hson,
    resolve_character_root_alias_path, resolve_gltf_camera_field_path,
    resolve_gltf_shading_base_path, resolve_mode_scoped_field_path, resolve_poses_map_path,
    transition_doc_to_literal, transition_fade_ms_schema, upsert_raw_hson_map_entry,
    validate_character_hson_source,
};
use crate::model::universal_inspector::{
    ChannelEdit, ChannelMask, LeafWrite, PathSegment, Presence, PropertyPath, SessionError,
};
use crate::ui::character_composer::components::ComposerOverrideRole;
use crate::ui::character_composer::state::{
    CharComposerTab, CharRightMode, CharacterComposerState, PartSourceMode,
};
use crate::ui::character_preview::CharacterPreviewState;

impl CharacterComposerState {
    /// Returns `true` when the active character's in-memory `.char.hson` working copy has unsaved edits.
    pub fn is_working_copy_dirty(&self, project: &EditorProject) -> bool {
        self.loaded_char_rel
            .as_deref()
            .and_then(|rel| project.hson_document(rel))
            .is_some_and(|hdoc| hdoc.dirty)
    }

    /// Returns `true` when `role` is explicitly overridden in the active `.char.hson` working copy.
    pub fn is_role_overridden(&self, project: &EditorProject, role: ComposerOverrideRole) -> bool {
        let Some(rel) = self.loaded_char_rel.as_deref() else {
            return false;
        };
        let Ok(source) = project.read_hson_text(rel) else {
            return false;
        };
        let kind = self
            .doc
            .as_ref()
            .map(|d| d.kind)
            .unwrap_or(ActorKind::Layered2d);
        let (path, schema) = match role {
            ComposerOverrideRole::CharScale => (
                resolve_mode_scoped_field_path(&source, kind, "scale", &[]),
                char_scale_schema(),
            ),
            ComposerOverrideRole::CharOffset => (
                resolve_mode_scoped_field_path(&source, kind, "offset", &[]),
                char_offset_schema(),
            ),
            ComposerOverrideRole::DefaultFadeMs => (
                resolve_character_root_alias_path(
                    &source,
                    "defaultFadeMs",
                    &["default_fade_ms", "defaultFade", "default_fade"],
                ),
                char_default_fade_schema(),
            ),
            ComposerOverrideRole::PartColor => {
                let Some(ref pid) = self.editing_part_id else {
                    return false;
                };
                (part_field_path(pid, "color"), part_color_schema())
            }
            ComposerOverrideRole::PartScale => {
                let Some(ref pid) = self.editing_part_id else {
                    return false;
                };
                (part_field_path(pid, "scale"), part_scale_schema())
            }
            ComposerOverrideRole::PartPivot => {
                let Some(ref pid) = self.editing_part_id else {
                    return false;
                };
                (part_field_path(pid, "pivot"), part_pivot_schema())
            }
        };
        let addr = character_property_address(rel, path);
        let snap = self.session.read(project, &addr, &schema);
        snap.presence == Presence::Explicit && snap.capabilities.can_revert
    }

    /// Reverts an overridden property via `PropertySession::revert_to_default` (`↺`), pushing
    /// 1 atomic Undo entry without touching disk.
    pub fn revert_override_role(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        role: ComposerOverrideRole,
    ) -> Result<bool, SessionError> {
        let (rel, source, _) = self
            .ensure_loaded_working_copy(project)
            .map_err(SessionError::InvalidWrite)?;
        let kind = self
            .doc
            .as_ref()
            .map(|d| d.kind)
            .unwrap_or(ActorKind::Layered2d);
        let (path, schema, label) = match role {
            ComposerOverrideRole::CharScale => (
                resolve_mode_scoped_field_path(&source, kind, "scale", &[]),
                char_scale_schema(),
                "Reverted character scale",
            ),
            ComposerOverrideRole::CharOffset => (
                resolve_mode_scoped_field_path(&source, kind, "offset", &[]),
                char_offset_schema(),
                "Reverted character offset",
            ),
            ComposerOverrideRole::DefaultFadeMs => (
                resolve_character_root_alias_path(
                    &source,
                    "defaultFadeMs",
                    &["default_fade_ms", "defaultFade", "default_fade"],
                ),
                char_default_fade_schema(),
                "Reverted default fade duration",
            ),
            ComposerOverrideRole::PartColor => {
                let pid = self
                    .editing_part_id
                    .clone()
                    .ok_or_else(|| SessionError::TargetNotFound("no part selected".into()))?;
                (
                    part_field_path(&pid, "color"),
                    part_color_schema(),
                    "Reverted part tint color",
                )
            }
            ComposerOverrideRole::PartScale => {
                let pid = self
                    .editing_part_id
                    .clone()
                    .ok_or_else(|| SessionError::TargetNotFound("no part selected".into()))?;
                (
                    part_field_path(&pid, "scale"),
                    part_scale_schema(),
                    "Reverted part scale",
                )
            }
            ComposerOverrideRole::PartPivot => {
                let pid = self
                    .editing_part_id
                    .clone()
                    .ok_or_else(|| SessionError::TargetNotFound("no part selected".into()))?;
                (
                    part_field_path(&pid, "pivot"),
                    part_pivot_schema(),
                    "Reverted part pivot",
                )
            }
        };
        self.scrub_in_progress = false;
        self.active_scrub_absent_path = None;
        self.active_scrub_shorthand_toon_field = None;
        let addr = character_property_address(&rel, path);
        let report = self
            .session
            .revert_to_default(project, &addr, &schema, None, None)?;
        if report.changed {
            self.refresh_after_session_mutation(
                project,
                preview,
                true,
                Some(label.to_string()),
            );
        }
        Ok(report.changed)
    }

    /// Ensures the active character's `.char.hson` is loaded into `project.hson_documents` and
    /// returns `(rel_path, current_source, source_generation)`.
    pub(super) fn ensure_loaded_working_copy(
        &mut self,
        project: &mut EditorProject,
    ) -> Result<(String, String, u64), String> {
        let rel = match self.loaded_char_rel.clone() {
            Some(r) => r,
            None => {
                let cid = self
                    .loaded_char_id
                    .as_deref()
                    .or_else(|| self.doc.as_ref().map(|d| d.name.as_str()))
                    .ok_or_else(|| "no character loaded in composer".to_string())?;
                let found = CharacterDocument::find_character_file_in_project(project, cid)
                    .ok_or_else(|| format!("character file for `{cid}` not found"))?;
                self.loaded_char_rel = Some(found.clone());
                found
            }
        };
        if project.hson_document(&rel).is_none() {
            let initial = project.read_hson_text(&rel)?;
            project.sync_hson_working_copy(&rel, &initial)?;
        }
        let hdoc = project
            .hson_document(&rel)
            .ok_or_else(|| format!("failed loading HSON working copy `{rel}`"))?;
        Ok((hdoc.path.clone(), hdoc.source.clone(), hdoc.source_generation))
    }

    pub(super) fn refresh_after_session_mutation(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        is_commit: bool,
        log_msg: Option<String>,
    ) {
        let prev_char_id = self.loaded_char_id.clone();
        if let Some(rel) = self.loaded_char_rel.clone() {
            if let Ok(source) = project.read_hson_text(&rel)
                && let Ok(parsed) = CharacterDocument::parse(&source)
            {
                self.loaded_char_id = Some(parsed.name.clone());
                self.doc = Some(parsed);
            }
            self.loaded_hson_generation = project
                .hson_document(&rel)
                .map(|hdoc| hdoc.source_generation);
            project.refresh_single_character(&rel);
        }
        self.last_project_rev = project.revision;
        self.sync_scalar_mirrors_from_doc();
        self.controls_dirty = true;
        if is_commit {
            self.ui_dirty = true;
        }

        let sink_requested_refresh = self
            .preview_sink
            .lock()
            .map(|mut st| st.take_pending_refresh())
            .unwrap_or(true);

        if let Some(prev) = preview {
            if let (Some(old_id), Some(new_id)) = (&prev_char_id, &self.loaded_char_id)
                && old_id != new_id
                && prev.selected_character.as_deref() == Some(old_id.as_str())
            {
                prev.selected_character = Some(new_id.clone());
            }
            if sink_requested_refresh || is_commit {
                prev.reload_catalog_keep_images();
            }
        }
        if let Some(msg) = log_msg {
            project.log_info(msg);
        }
    }

    /// Scaffolds a brand-new character file from scratch using `CharacterDocument::to_hson()`
    /// into `EditorProject::hson_documents` working copy (+ VFS overlay), leaving disk clean until
    /// explicit Save!
    ///
    /// Enforces create-only uniqueness across disk, `hson_documents`, `assets`, and `psd_overlay`
    /// BEFORE cancelling any scrub or touching working-copy state (Astra Review P0-01).
    pub fn scaffold_new_character(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        name: String,
        kind: ActorKind,
    ) -> Result<String, String> {
        let (clean_name, rel) = CharacterDocument::check_create_character_collision(project, &name)?;

        let _ = self.session.cancel_scrub(project);
        self.scrub_in_progress = false;
        self.active_scrub_absent_path = None;
        self.active_scrub_shorthand_toon_field = None;

        let doc = CharacterDocument::new_with_kind(clean_name.clone(), kind);
        let initial_hson = doc.to_hson();
        project.create_new_hson_working_copy(&rel, &initial_hson)?;
        project.refresh_single_character(&rel);

        self.new_char_open = false;
        self.new_char_name.clear();
        self.loaded_char_id = Some(clean_name.clone());
        self.loaded_char_rel = Some(rel.clone());
        self.loaded_hson_generation = project
            .hson_document(&rel)
            .map(|hdoc| hdoc.source_generation);
        self.doc = Some(doc);
        self.right_mode = CharRightMode::Composer;
        self.composer_tab = match kind {
            ActorKind::Video => CharComposerTab::Motions,
            ActorKind::Layered2d | ActorKind::Gltf => CharComposerTab::Parts,
        };
        self.reset_part_form("body".to_string());
        self.selected_expr = None;
        self.expr_rename_input.clear();
        self.pending_seed_expr_rename = true;
        self.sync_mode_forms_from_doc(project);
        self.last_project_rev = project.revision;
        self.ui_dirty = true;
        self.controls_dirty = true;

        if let Some(prev) = preview {
            prev.selected_character = Some(clean_name.clone());
            prev.selected_poses.clear();
            prev.selected_motion = None;
            prev.reload_catalog_keep_images();
        }
        project.log_info(format!(
            "Created {} character `{clean_name}` in working copy ({rel})",
            kind.label()
        ));
        Ok(rel)
    }

    /// Explicitly flushes the active `.char.hson` working copy to disk verbatim **without**
    /// re-serializing via `to_hson()`.
    ///
    /// Shares `HsonDocument::create_only_until_saved` with `EditorProject::save_all_dirty` as the
    /// single authoritative first-save ownership flag (`P0-03`, `P1-01`).
    pub fn save_character_to_disk(&mut self, project: &mut EditorProject) -> Result<bool, String> {
        let _ = self.commit_any_pending_scrub(project);
        let Some(rel) = self.loaded_char_rel.clone() else {
            return Ok(false);
        };
        let wrote = CharacterDocument::flush_working_copy_to_disk(project, &rel)?;
        if wrote {
            if let Some(ref doc) = self.doc
                && let Err(warn) = doc.validate_in_project(&project.root)
            {
                project.log_warn(format!("Character validation note: {warn}"));
            }
            project.log_info(format!("Saved `{rel}` to disk"));
            self.ui_dirty = true;
            self.controls_dirty = true;
        }
        Ok(wrote)
    }

    fn commit_any_pending_scrub(&mut self, project: &mut EditorProject) -> bool {
        self.scrub_in_progress = false;
        self.active_scrub_absent_path = None;
        self.active_scrub_shorthand_toon_field = None;
        project.commit_any_active_edit_transaction()
    }

    /// Cancels an active 60Hz scalar or color scrub (`Escape` / `PointerCancel`), restoring
    /// pre-scrub HSON working copy, dirty flag, and character preview with **0** Undo eviction!
    pub fn cancel_active_scrub(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
    ) -> bool {
        self.scrub_in_progress = false;
        self.active_scrub_absent_path = None;
        self.active_scrub_shorthand_toon_field = None;
        let cancelled = self.session.cancel_scrub(project);
        if cancelled {
            self.refresh_after_session_mutation(project, preview, true, None);
        }
        cancelled
    }

    pub(super) fn apply_session_write(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        path: PropertyPath,
        schema: PropertySchema,
        write: LeafWrite,
        committed: bool,
        commit_log: Option<String>,
    ) -> Result<bool, SessionError> {
        let (rel, _, _) = self
            .ensure_loaded_working_copy(project)
            .map_err(SessionError::InvalidWrite)?;
        let addr = character_property_address(&rel, path);
        let report = if committed {
            self.scrub_in_progress = false;
            self.active_scrub_absent_path = None;
            self.active_scrub_shorthand_toon_field = None;
            self.session
                .commit(project, &addr, &schema, write, None, None)?
        } else {
            self.scrub_in_progress = true;
            self.session
                .scrub_preview(project, &addr, &schema, write, None, None)?
        };
        self.refresh_after_session_mutation(
            project,
            preview,
            committed,
            if committed && report.changed {
                commit_log
            } else {
                None
            },
        );
        Ok(report.changed)
    }

    fn build_sequence_write(
        &mut self,
        current_source: &str,
        path: &PropertyPath,
        full_values: Vec<NumericLiteral>,
        partial_mask: ChannelMask,
        prefer_list_when_absent: bool,
    ) -> LeafWrite {
        if !self.scrub_in_progress {
            if !is_character_hson_path_present(current_source, path) {
                self.active_scrub_absent_path = Some(path.clone());
            } else {
                self.active_scrub_absent_path = None;
            }
        }
        let absent_in_baseline = self.active_scrub_absent_path.as_ref() == Some(path)
            || (!self.scrub_in_progress && !is_character_hson_path_present(current_source, path));

        if absent_in_baseline {
            if prefer_list_when_absent {
                let items = full_values
                    .into_iter()
                    .map(PropertyLiteral::Number)
                    .collect();
                LeafWrite::SetLiteral(PropertyLiteral::List(items))
            } else {
                let full_mask = ChannelMask::first_n(full_values.len());
                LeafWrite::SetChannels(ChannelEdit::new(full_mask, full_values))
            }
        } else {
            LeafWrite::SetChannels(ChannelEdit::new(partial_mask, full_values))
        }
    }

    fn commit_batch_ops(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        ops: &[CharacterBatchOp],
        log_msg: impl Into<String>,
    ) -> Result<bool, String> {
        let _ = self.commit_any_pending_scrub(project);
        let (rel, source, generation) = self.ensure_loaded_working_copy(project)?;
        let next_source = apply_character_hson_ops_to_source(
            &source,
            generation,
            &self.session.hson_backend,
            self.session.schema_bundles(),
            &rel,
            ops,
        )
        .map_err(|e| e.to_string())?;
        if next_source == source {
            return Ok(false);
        }
        let applied = project.apply_hson_edit(&rel, None, next_source)?;
        if applied {
            self.refresh_after_session_mutation(project, preview, true, Some(log_msg.into()));
        }
        Ok(applied)
    }

    // -----------------------------------------------------------------------
    // 1. Character Metadata & Base Transform (`name`, `kind`, `scale`, `offset`, `defaultFadeMs`)
    // -----------------------------------------------------------------------

    pub fn edit_character_name(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        new_name: &str,
    ) -> Result<bool, SessionError> {
        let trimmed = new_name.trim();
        if trimmed.is_empty() {
            return Err(SessionError::InvalidWrite(
                "character `name` must not be empty".into(),
            ));
        }
        self.char_name_input = trimmed.to_string();
        self.apply_session_write(
            project,
            preview,
            PropertyPath::field("name"),
            char_name_schema(),
            LeafWrite::SetLiteral(PropertyLiteral::String(trimmed.to_string())),
            true,
            Some(format!("Renamed character ID to `{trimmed}`")),
        )
    }

    pub fn edit_character_kind(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        target_kind: ActorKind,
    ) -> Result<bool, SessionError> {
        let (_, source, _) = self
            .ensure_loaded_working_copy(project)
            .map_err(SessionError::InvalidWrite)?;
        let path = PropertyPath::field("kind");
        let write = enum_write_preserving_style(&source, &path, target_kind.as_hson_str());
        let changed = self.apply_session_write(
            project,
            preview,
            path,
            char_kind_schema(),
            write,
            true,
            Some(format!("Switched actor mode to {}", target_kind.label())),
        )?;
        if changed {
            if target_kind == ActorKind::Video && self.composer_tab == CharComposerTab::Parts {
                self.composer_tab = CharComposerTab::Motions;
            }
            self.sync_mode_forms_from_doc(project);
        }
        Ok(changed)
    }

    pub fn edit_character_scale(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        scale: f64,
        committed: bool,
    ) -> Result<bool, SessionError> {
        let clamped = scale.clamp(0.01, 16.0);
        self.char_scale_val = clamped as f32;
        let (_, source, _) = self
            .ensure_loaded_working_copy(project)
            .map_err(SessionError::InvalidWrite)?;
        let kind = self
            .doc
            .as_ref()
            .map(|d| d.kind)
            .unwrap_or(ActorKind::Layered2d);
        let path = resolve_mode_scoped_field_path(&source, kind, "scale", &[]);
        self.apply_session_write(
            project,
            preview,
            path,
            char_scale_schema(),
            LeafWrite::SetLiteral(PropertyLiteral::float(clamped)),
            committed,
            Some(format!("Set character scale = {clamped:.2}")),
        )
    }

    pub fn edit_character_offset_axis(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        axis: u8,
        value: f64,
        committed: bool,
    ) -> Result<bool, SessionError> {
        let idx = usize::from(axis.min(1));
        self.char_offset_val[idx] = value as f32;
        let (_, source, _) = self
            .ensure_loaded_working_copy(project)
            .map_err(SessionError::InvalidWrite)?;
        let kind = self
            .doc
            .as_ref()
            .map(|d| d.kind)
            .unwrap_or(ActorKind::Layered2d);
        let path = resolve_mode_scoped_field_path(&source, kind, "offset", &[]);
        let full = vec![
            NumericLiteral::Float(f64::from(self.char_offset_val[0])),
            NumericLiteral::Float(f64::from(self.char_offset_val[1])),
        ];
        let write = self.build_sequence_write(
            &source,
            &path,
            full,
            ChannelMask::for_channel(axis.min(1)),
            false,
        );
        self.apply_session_write(
            project,
            preview,
            path,
            char_offset_schema(),
            write,
            committed,
            Some(format!(
                "Set character offset = ({:.1}, {:.1})",
                self.char_offset_val[0], self.char_offset_val[1]
            )),
        )
    }

    pub fn edit_default_fade_ms(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        fade_ms: u32,
        committed: bool,
    ) -> Result<bool, SessionError> {
        let clamped = fade_ms.min(60_000);
        self.default_fade_val = Some(clamped);
        let (_, source, _) = self
            .ensure_loaded_working_copy(project)
            .map_err(SessionError::InvalidWrite)?;
        let preferred = if prefers_camel_case_hson(&source) {
            "defaultFadeMs"
        } else {
            "default_fade_ms"
        };
        let path = resolve_character_root_alias_path(
            &source,
            preferred,
            &["defaultFadeMs", "default_fade_ms"],
        );
        self.apply_session_write(
            project,
            preview,
            path,
            char_default_fade_schema(),
            LeafWrite::SetLiteral(PropertyLiteral::int(i64::from(clamped))),
            committed,
            Some(format!("Set default fade = {clamped}ms")),
        )
    }

    // -----------------------------------------------------------------------
    // 2. Live 60Hz Part Properties (`offset`, `scale`, `pivot`, `layer`, `color`, `rect`, `mask.ref`)
    // -----------------------------------------------------------------------

    pub fn edit_part_offset_axis(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        axis: u8,
        value: f64,
        committed: bool,
    ) -> Result<bool, SessionError> {
        let idx = usize::from(axis.min(1));
        self.part_offset_val[idx] = value as f32;
        let Some(part_id) = self.editing_part_id.clone() else {
            self.controls_dirty = true;
            return Ok(false);
        };
        let (_, source, _) = self
            .ensure_loaded_working_copy(project)
            .map_err(SessionError::InvalidWrite)?;
        let path = part_field_path(&part_id, "offset");
        let full = vec![
            NumericLiteral::Float(f64::from(self.part_offset_val[0])),
            NumericLiteral::Float(f64::from(self.part_offset_val[1])),
        ];
        let write = self.build_sequence_write(
            &source,
            &path,
            full,
            ChannelMask::for_channel(axis.min(1)),
            false,
        );
        self.apply_session_write(
            project,
            preview,
            path,
            part_offset_schema(),
            write,
            committed,
            Some(format!(
                "Updated part `{part_id}` offset = ({:.1}, {:.1})",
                self.part_offset_val[0], self.part_offset_val[1]
            )),
        )
    }

    pub fn edit_part_scale(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        scale: f64,
        committed: bool,
    ) -> Result<bool, SessionError> {
        let clamped = scale.clamp(0.0, 16.0);
        self.part_scale_val = clamped as f32;
        let Some(part_id) = self.editing_part_id.clone() else {
            self.controls_dirty = true;
            return Ok(false);
        };
        let path = part_field_path(&part_id, "scale");
        self.apply_session_write(
            project,
            preview,
            path,
            part_scale_schema(),
            LeafWrite::SetLiteral(PropertyLiteral::float(clamped)),
            committed,
            Some(format!("Updated part `{part_id}` scale = {clamped:.2}")),
        )
    }

    pub fn edit_part_pivot_axis(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        axis: u8,
        value: f64,
        committed: bool,
    ) -> Result<bool, SessionError> {
        let idx = usize::from(axis.min(1));
        self.part_pivot_val[idx] = value as f32;
        let Some(part_id) = self.editing_part_id.clone() else {
            self.controls_dirty = true;
            return Ok(false);
        };
        let (_, source, _) = self
            .ensure_loaded_working_copy(project)
            .map_err(SessionError::InvalidWrite)?;
        let path = part_field_path(&part_id, "pivot");
        let full = vec![
            NumericLiteral::Float(f64::from(self.part_pivot_val[0])),
            NumericLiteral::Float(f64::from(self.part_pivot_val[1])),
        ];
        let write = self.build_sequence_write(
            &source,
            &path,
            full,
            ChannelMask::for_channel(axis.min(1)),
            false,
        );
        self.apply_session_write(
            project,
            preview,
            path,
            part_pivot_schema(),
            write,
            committed,
            Some(format!(
                "Updated part `{part_id}` pivot = ({:.1}, {:.1})",
                self.part_pivot_val[0], self.part_pivot_val[1]
            )),
        )
    }

    pub fn edit_part_layer(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        layer: f64,
        committed: bool,
    ) -> Result<bool, SessionError> {
        self.part_layer_val = layer as f32;
        let Some(part_id) = self.editing_part_id.clone() else {
            self.controls_dirty = true;
            return Ok(false);
        };
        let path = part_field_path(&part_id, "layer");
        self.apply_session_write(
            project,
            preview,
            path,
            part_layer_schema(),
            LeafWrite::SetLiteral(PropertyLiteral::float(layer)),
            committed,
            Some(format!("Updated part `{part_id}` layer = {layer:.1}")),
        )
    }

    pub fn edit_part_color_rgba(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        next_rgba: [u8; 4],
        changed_mask: ChannelMask,
        committed: bool,
    ) -> Result<bool, SessionError> {
        let mask = changed_mask & ChannelMask::RGBA;
        if mask.is_empty() {
            return Ok(false);
        }
        for ch in 0..4u8 {
            if mask.contains(ch) {
                self.part_color_rgba[usize::from(ch)] = next_rgba[usize::from(ch)];
            }
        }
        let Some(part_id) = self.editing_part_id.clone() else {
            self.controls_dirty = true;
            return Ok(false);
        };
        let (_, source, _) = self
            .ensure_loaded_working_copy(project)
            .map_err(SessionError::InvalidWrite)?;
        let path = part_field_path(&part_id, "color");
        let full = vec![
            NumericLiteral::Int(i64::from(self.part_color_rgba[0])),
            NumericLiteral::Int(i64::from(self.part_color_rgba[1])),
            NumericLiteral::Int(i64::from(self.part_color_rgba[2])),
            NumericLiteral::Int(i64::from(self.part_color_rgba[3])),
        ];
        let write = self.build_sequence_write(&source, &path, full, mask, true);
        self.apply_session_write(
            project,
            preview,
            path,
            part_color_schema(),
            write,
            committed,
            Some(format!(
                "Updated part `{part_id}` RGBA = [{}, {}, {}, {}]",
                self.part_color_rgba[0],
                self.part_color_rgba[1],
                self.part_color_rgba[2],
                self.part_color_rgba[3]
            )),
        )
    }

    pub fn edit_part_rect_channel(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        channel: u8,
        value: f64,
        committed: bool,
    ) -> Result<bool, SessionError> {
        let idx = usize::from(channel.min(3));
        self.part_rect_val[idx] = value.max(0.0) as f32;
        if !self.part_rect_enabled {
            self.controls_dirty = true;
            return Ok(false);
        }
        let Some(part_id) = self.editing_part_id.clone() else {
            self.controls_dirty = true;
            return Ok(false);
        };
        let (_, source, _) = self
            .ensure_loaded_working_copy(project)
            .map_err(SessionError::InvalidWrite)?;
        let path = part_field_path(&part_id, "rect");
        let full = vec![
            NumericLiteral::Float(f64::from(self.part_rect_val[0])),
            NumericLiteral::Float(f64::from(self.part_rect_val[1])),
            NumericLiteral::Float(f64::from(self.part_rect_val[2])),
            NumericLiteral::Float(f64::from(self.part_rect_val[3])),
        ];
        let write = self.build_sequence_write(
            &source,
            &path,
            full,
            ChannelMask::for_channel(channel.min(3)),
            true,
        );
        self.apply_session_write(
            project,
            preview,
            path,
            part_rect_schema(),
            write,
            committed,
            Some(format!("Updated part `{part_id}` sub-rect")),
        )
    }

    pub fn edit_part_mask_ref(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        reference: u8,
        committed: bool,
    ) -> Result<bool, SessionError> {
        self.part_mask_ref_val = reference;
        let Some(_kind) = self.part_mask_mode.as_kind() else {
            self.controls_dirty = true;
            return Ok(false);
        };
        let Some(part_id) = self.editing_part_id.clone() else {
            self.controls_dirty = true;
            return Ok(false);
        };
        let (_, source, _) = self
            .ensure_loaded_working_copy(project)
            .map_err(SessionError::InvalidWrite)?;
        let mask_path = part_field_path(&part_id, "mask");
        if !is_character_hson_path_present(&source, &mask_path) {
            self.controls_dirty = true;
            return Ok(false);
        }
        let path = PropertyPath::new(vec![
            PathSegment::Field("parts".to_owned()),
            PathSegment::MapKey(part_id.clone()),
            PathSegment::Field("mask".to_owned()),
            PathSegment::Field("ref".to_owned()),
        ]);
        self.apply_session_write(
            project,
            preview,
            path,
            part_mask_ref_schema(),
            LeafWrite::SetLiteral(PropertyLiteral::int(i64::from(reference))),
            committed,
            Some(format!("Updated part `{part_id}` mask ref = {reference}")),
        )
    }

    pub fn edit_part_blend_live(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        blend: PartBlendMode,
    ) -> Result<bool, SessionError> {
        self.part_blend = blend;
        self.ui_dirty = true;
        self.controls_dirty = true;
        let Some(part_id) = self.editing_part_id.clone() else {
            return Ok(false);
        };
        let (rel, source, _) = self
            .ensure_loaded_working_copy(project)
            .map_err(SessionError::InvalidWrite)?;
        let path = part_field_path(&part_id, "blend");
        if blend == PartBlendMode::Normal {
            if !is_character_hson_path_present(&source, &path) {
                return Ok(false);
            }
            let addr = character_property_address(&rel, path);
            let rep =
                self.session
                    .revert_to_default(project, &addr, &part_blend_schema(), None, None)?;
            self.refresh_after_session_mutation(
                project,
                preview,
                true,
                Some(format!("Reset part `{part_id}` blend to Normal")),
            );
            Ok(rep.changed)
        } else {
            let write = enum_write_preserving_style(&source, &path, blend.as_hson_str());
            self.apply_session_write(
                project,
                preview,
                path,
                part_blend_schema(),
                write,
                true,
                Some(format!("Set part `{part_id}` blend = {}", blend.label())),
            )
        }
    }

    // -----------------------------------------------------------------------
    // 3. Slots, Parts, Expressions, Motions & Transitions Lossless Commits
    // -----------------------------------------------------------------------

    pub fn commit_add_slot(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        slot_name: &str,
    ) -> Result<bool, SessionError> {
        let trimmed = slot_name.trim();
        if trimmed.is_empty() {
            return Ok(false);
        }
        let (_, source, _) = self
            .ensure_loaded_working_copy(project)
            .map_err(SessionError::InvalidWrite)?;
        let existing_len = self
            .doc
            .as_ref()
            .and_then(|d| (!d.slots.iter().any(|s| s == trimmed)).then_some(d.slots.len()));
        let Some(index) = existing_len else {
            return Ok(false);
        };
        let write = if is_character_hson_path_present(&source, &PropertyPath::field("slots")) {
            LeafWrite::InsertListItem {
                index: Some(index),
                value: PropertyLiteral::String(trimmed.to_string()),
            }
        } else {
            LeafWrite::SetLiteral(PropertyLiteral::List(vec![PropertyLiteral::String(
                trimmed.to_string(),
            )]))
        };
        self.apply_session_write(
            project,
            preview,
            PropertyPath::field("slots"),
            char_string_list_schema("slots", "Slots"),
            write,
            true,
            Some(format!("Added slot `{trimmed}`")),
        )
    }

    pub fn commit_remove_slot(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        slot_name: &str,
    ) -> Result<bool, SessionError> {
        let (_, source, _) = self
            .ensure_loaded_working_copy(project)
            .map_err(SessionError::InvalidWrite)?;
        let index = hson::parse_spanned(&source)
            .ok()
            .and_then(|sp| {
                sp.root
                    .as_map()?
                    .get_value("slots")?
                    .as_seq()?
                    .elements
                    .iter()
                    .position(|el| el.value.as_str() == Some(slot_name))
            });
        let Some(idx) = index else {
            return Ok(false);
        };
        self.apply_session_write(
            project,
            preview,
            PropertyPath::field("slots"),
            char_string_list_schema("slots", "Slots"),
            LeafWrite::RemoveListItem {
                index: idx,
                expected_item_id: None,
            },
            true,
            Some(format!("Removed slot `{slot_name}`")),
        )
    }

    pub fn commit_upsert_part_from_form(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
    ) -> Result<String, String> {
        let _ = self.commit_any_pending_scrub(project);
        let source_val = self.part_texture.trim().to_string();
        if source_val.is_empty() {
            return Err(match self.part_source_mode {
                PartSourceMode::Texture => "Select or enter a texture ID for the part".into(),
                PartSourceMode::Path => "Enter a relative image path for the part".into(),
            });
        }
        let part_id = {
            let raw = self.part_id.trim();
            if raw.is_empty() {
                source_val
                    .rsplit('/')
                    .next()
                    .unwrap_or(&source_val)
                    .trim_end_matches(".png")
                    .trim_end_matches(".webp")
                    .to_string()
            } else {
                raw.to_string()
            }
        };
        let slot = {
            let s = self.part_slot.trim();
            (!s.is_empty()).then(|| s.to_string())
        };
        let rect = self.part_rect_enabled.then_some(self.part_rect_val);
        let mask = self.build_part_mask_from_form();
        let source_mode = self.part_source_mode;

        let (rel, initial_source, generation) = self.ensure_loaded_working_copy(project)?;
        let part_exists = is_character_hson_path_present(
            &initial_source,
            &PropertyPath::new(vec![
                PathSegment::Field("parts".into()),
                PathSegment::MapKey(part_id.clone()),
            ]),
        );

        let mut working = initial_source.clone();

        // 1. Add declared slot if missing in `slots` list.
        if let Some(ref s) = slot {
            let slot_in_hson = hson::parse_spanned(&working)
                .ok()
                .and_then(|sp| {
                    sp.root
                        .as_map()?
                        .get_value("slots")?
                        .as_seq()
                        .map(|seq| (seq.len(), seq.elements.iter().any(|e| e.value.as_str() == Some(s.as_str()))))
                });
            match slot_in_hson {
                Some((len, false)) => {
                    working = apply_character_hson_ops_to_source(
                        &working,
                        generation,
                        &self.session.hson_backend,
                        self.session.schema_bundles(),
                        &rel,
                        &[CharacterBatchOp::Write {
                            path: PropertyPath::field("slots"),
                            schema: char_string_list_schema("slots", "Slots"),
                            write: LeafWrite::InsertListItem {
                                index: Some(len),
                                value: PropertyLiteral::String(s.clone()),
                            },
                        }],
                    )
                    .map_err(|e| e.to_string())?;
                }
                None => {
                    working = apply_character_hson_ops_to_source(
                        &working,
                        generation,
                        &self.session.hson_backend,
                        self.session.schema_bundles(),
                        &rel,
                        &[CharacterBatchOp::Write {
                            path: PropertyPath::field("slots"),
                            schema: char_string_list_schema("slots", "Slots"),
                            write: LeafWrite::SetLiteral(PropertyLiteral::List(vec![
                                PropertyLiteral::String(s.clone()),
                            ])),
                        }],
                    )
                    .map_err(|e| e.to_string())?;
                }
                Some((_, true)) => {}
            }
        }

        // 2. Patch fields in-place when `part_id` already exists (preserving comments & custom fields!),
        //    or append a new map entry when `part_id` is new.
        if part_exists {
            let mut ops = Vec::new();
            match source_mode {
                PartSourceMode::Texture => {
                    ops.push(CharacterBatchOp::Write {
                        path: part_field_path(&part_id, "texture"),
                        schema: char_string_prop_schema("texture", "Texture"),
                        write: LeafWrite::SetLiteral(PropertyLiteral::String(source_val)),
                    });
                    ops.push(CharacterBatchOp::RevertIfPresent {
                        path: part_field_path(&part_id, "path"),
                        schema: char_string_prop_schema("path", "Path"),
                    });
                }
                PartSourceMode::Path => {
                    ops.push(CharacterBatchOp::Write {
                        path: part_field_path(&part_id, "path"),
                        schema: char_string_prop_schema("path", "Path"),
                        write: LeafWrite::SetLiteral(PropertyLiteral::String(source_val)),
                    });
                    ops.push(CharacterBatchOp::RevertIfPresent {
                        path: part_field_path(&part_id, "texture"),
                        schema: char_string_prop_schema("texture", "Texture"),
                    });
                }
            }
            if let Some(ref s) = slot {
                ops.push(CharacterBatchOp::Write {
                    path: part_field_path(&part_id, "slot"),
                    schema: char_string_prop_schema("slot", "Slot"),
                    write: LeafWrite::SetLiteral(PropertyLiteral::String(s.clone())),
                });
            } else {
                ops.push(CharacterBatchOp::RevertIfPresent {
                    path: part_field_path(&part_id, "slot"),
                    schema: char_string_prop_schema("slot", "Slot"),
                });
            }

            let off_path = part_field_path(&part_id, "offset");
            let off_vec = vec![
                NumericLiteral::Float(f64::from(self.part_offset_val[0])),
                NumericLiteral::Float(f64::from(self.part_offset_val[1])),
            ];
            ops.push(CharacterBatchOp::Write {
                path: off_path.clone(),
                schema: part_offset_schema(),
                write: LeafWrite::SetChannels(ChannelEdit::new(ChannelMask::first_n(2), off_vec)),
            });

            let scale_path = part_field_path(&part_id, "scale");
            if (self.part_scale_val - 1.0).abs() > 1e-4
                || is_character_hson_path_present(&working, &scale_path)
            {
                ops.push(CharacterBatchOp::Write {
                    path: scale_path,
                    schema: part_scale_schema(),
                    write: LeafWrite::SetLiteral(PropertyLiteral::float(f64::from(
                        self.part_scale_val,
                    ))),
                });
            }

            let pivot_path = part_field_path(&part_id, "pivot");
            if self.part_pivot_val[0].abs() > 1e-4
                || self.part_pivot_val[1].abs() > 1e-4
                || is_character_hson_path_present(&working, &pivot_path)
            {
                ops.push(CharacterBatchOp::Write {
                    path: pivot_path,
                    schema: part_pivot_schema(),
                    write: LeafWrite::SetChannels(ChannelEdit::new(
                        ChannelMask::first_n(2),
                        vec![
                            NumericLiteral::Float(f64::from(self.part_pivot_val[0])),
                            NumericLiteral::Float(f64::from(self.part_pivot_val[1])),
                        ],
                    )),
                });
            }

            ops.push(CharacterBatchOp::Write {
                path: part_field_path(&part_id, "layer"),
                schema: part_layer_schema(),
                write: LeafWrite::SetLiteral(PropertyLiteral::float(f64::from(self.part_layer_val))),
            });

            let blend_path = part_field_path(&part_id, "blend");
            if self.part_blend == PartBlendMode::Normal {
                ops.push(CharacterBatchOp::RevertIfPresent {
                    path: blend_path,
                    schema: part_blend_schema(),
                });
            } else {
                let w = enum_write_preserving_style(&working, &blend_path, self.part_blend.as_hson_str());
                ops.push(CharacterBatchOp::Write {
                    path: blend_path,
                    schema: part_blend_schema(),
                    write: w,
                });
            }

            let color_path = part_field_path(&part_id, "color");
            if self.part_color_rgba == [255, 255, 255, 255] {
                ops.push(CharacterBatchOp::RevertIfPresent {
                    path: color_path,
                    schema: part_color_schema(),
                });
            } else {
                let c_nums = vec![
                    NumericLiteral::Int(i64::from(self.part_color_rgba[0])),
                    NumericLiteral::Int(i64::from(self.part_color_rgba[1])),
                    NumericLiteral::Int(i64::from(self.part_color_rgba[2])),
                    NumericLiteral::Int(i64::from(self.part_color_rgba[3])),
                ];
                let c_write = if is_character_hson_path_present(&working, &color_path) {
                    LeafWrite::SetChannels(ChannelEdit::new(ChannelMask::RGBA, c_nums))
                } else {
                    LeafWrite::SetLiteral(PropertyLiteral::List(
                        c_nums.into_iter().map(PropertyLiteral::Number).collect(),
                    ))
                };
                ops.push(CharacterBatchOp::Write {
                    path: color_path,
                    schema: part_color_schema(),
                    write: c_write,
                });
            }

            let rect_path = part_field_path(&part_id, "rect");
            if let Some(r) = rect {
                let r_nums = vec![
                    NumericLiteral::Float(f64::from(r[0])),
                    NumericLiteral::Float(f64::from(r[1])),
                    NumericLiteral::Float(f64::from(r[2])),
                    NumericLiteral::Float(f64::from(r[3])),
                ];
                let r_write = if is_character_hson_path_present(&working, &rect_path) {
                    LeafWrite::SetChannels(ChannelEdit::new(ChannelMask::RGBA, r_nums))
                } else {
                    LeafWrite::SetLiteral(PropertyLiteral::List(
                        r_nums.into_iter().map(PropertyLiteral::Number).collect(),
                    ))
                };
                ops.push(CharacterBatchOp::Write {
                    path: rect_path,
                    schema: part_rect_schema(),
                    write: r_write,
                });
            } else {
                ops.push(CharacterBatchOp::RevertIfPresent {
                    path: rect_path,
                    schema: part_rect_schema(),
                });
            }

            let mask_path = part_field_path(&part_id, "mask");
            if let Some(m) = mask {
                let mask_sub = |sub: &str| {
                    PropertyPath::new(vec![
                        PathSegment::Field("parts".into()),
                        PathSegment::MapKey(part_id.clone()),
                        PathSegment::Field("mask".into()),
                        PathSegment::Field(sub.into()),
                    ])
                };
                let kind_p = mask_sub("kind");
                let kind_w = enum_write_preserving_style(&working, &kind_p, m.kind.as_hson_str());
                ops.push(CharacterBatchOp::Write {
                    path: kind_p,
                    schema: char_string_prop_schema("kind", "Mask Kind"),
                    write: kind_w,
                });
                ops.push(CharacterBatchOp::Write {
                    path: mask_sub("ref"),
                    schema: part_mask_ref_schema(),
                    write: LeafWrite::SetLiteral(PropertyLiteral::int(i64::from(m.reference))),
                });
                if let Some(vis) = m.visible {
                    ops.push(CharacterBatchOp::Write {
                        path: mask_sub("visible"),
                        schema: char_bool_prop_schema("visible", "Visible"),
                        write: LeafWrite::SetLiteral(PropertyLiteral::Bool(vis)),
                    });
                } else {
                    ops.push(CharacterBatchOp::RevertIfPresent {
                        path: mask_sub("visible"),
                        schema: char_bool_prop_schema("visible", "Visible"),
                    });
                }
                let cov_p = mask_sub("coverage");
                if let Some(cov) = m.coverage {
                    let cov_w = enum_write_preserving_style(&working, &cov_p, cov.as_hson_str());
                    ops.push(CharacterBatchOp::Write {
                        path: cov_p,
                        schema: char_string_prop_schema("coverage", "Coverage"),
                        write: cov_w,
                    });
                } else {
                    ops.push(CharacterBatchOp::RevertIfPresent {
                        path: cov_p,
                        schema: char_string_prop_schema("coverage", "Coverage"),
                    });
                }
            } else {
                ops.push(CharacterBatchOp::RevertIfPresent {
                    path: mask_path,
                    schema: char_string_prop_schema("mask", "Mask"),
                });
            }

            working = apply_character_hson_ops_to_source(
                &working,
                generation,
                &self.session.hson_backend,
                self.session.schema_bundles(),
                &rel,
                &ops,
            )
            .map_err(|e| e.to_string())?;
        } else {
            let new_part = CharacterPartDoc {
                texture: (source_mode == PartSourceMode::Texture).then(|| source_val.clone()),
                path: (source_mode == PartSourceMode::Path).then_some(source_val),
                slot,
                offset: self.part_offset_val,
                scale: self.part_scale_val,
                pivot: self.part_pivot_val,
                layer: self.part_layer_val,
                blend: self.part_blend,
                color: self.part_color_rgba,
                rect,
                mask,
            };
            let raw_part = format_new_part_entry_hson(&new_part);
            working = upsert_raw_hson_map_entry(
                &working,
                generation,
                &["parts"],
                &part_id,
                true,
                &raw_part,
            )?;

            // Seed a `"Default"` expression + `basis` if the character had zero expressions.
            let has_any_expr = CharacterDocument::parse(&working)
                .map(|d| !d.expressions.is_empty())
                .unwrap_or(true);
            if !has_any_expr {
                let def_expr = CharacterExpressionDoc {
                    slot: None,
                    parts: vec![part_id.clone()],
                    expressions: Vec::new(),
                };
                working = upsert_raw_hson_map_entry(
                    &working,
                    generation,
                    &["expressions"],
                    "Default",
                    true,
                    &format_new_expression_entry_hson(&def_expr),
                )?;
                working = apply_character_hson_ops_to_source(
                    &working,
                    generation,
                    &self.session.hson_backend,
                    self.session.schema_bundles(),
                    &rel,
                    &[CharacterBatchOp::Write {
                        path: PropertyPath::field("basis"),
                        schema: char_string_list_schema("basis", "Basis"),
                        write: LeafWrite::SetLiteral(PropertyLiteral::List(vec![
                            PropertyLiteral::String("Default".to_string()),
                        ])),
                    }],
                )
                .map_err(|e| e.to_string())?;
                self.selected_expr = Some("Default".to_string());
                self.expr_rename_input = "Default".to_string();
                self.pending_seed_expr_rename = true;
            }
        }

        validate_character_hson_source(&working)?;
        self.editing_part_id = Some(part_id.clone());
        self.part_id = part_id.clone();
        self.pending_seed_part = true;

        if working != initial_source {
            let applied = project.apply_hson_edit(&rel, None, working)?;
            if applied {
                self.refresh_after_session_mutation(
                    project,
                    preview,
                    true,
                    Some(format!("Updated part `{part_id}`")),
                );
            }
        } else {
            self.controls_dirty = true;
            self.ui_dirty = true;
        }
        Ok(part_id)
    }

    pub fn commit_rename_editing_part(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
    ) -> Result<String, String> {
        let _ = self.commit_any_pending_scrub(project);
        let old_id = self
            .editing_part_id
            .clone()
            .ok_or_else(|| "no part selected for rename".to_string())?;
        let new_id = self.part_id.trim().to_string();
        let (rel, source, generation) = self.ensure_loaded_working_copy(project)?;
        let next_source = rename_character_part_in_hson(&source, generation, &old_id, &new_id)?;
        self.editing_part_id = Some(new_id.clone());
        self.part_id = new_id.clone();
        self.pending_seed_part = true;
        project.apply_hson_edit(&rel, None, next_source)?;
        self.refresh_after_session_mutation(
            project,
            preview,
            true,
            Some(format!("Renamed part `{old_id}` -> `{new_id}`")),
        );
        Ok(new_id)
    }

    pub fn commit_duplicate_part(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        source_id: &str,
    ) -> Result<String, String> {
        let _ = self.commit_any_pending_scrub(project);
        let (rel, source, generation) = self.ensure_loaded_working_copy(project)?;
        let (next_source, new_id) =
            duplicate_character_map_entry_in_hson(&source, generation, "parts", source_id, None)?;
        project.apply_hson_edit(&rel, None, next_source)?;
        self.refresh_after_session_mutation(
            project,
            preview,
            true,
            Some(format!("Duplicated part `{source_id}` -> `{new_id}`")),
        );
        if let Some(part) = self.doc.as_ref().and_then(|d| d.parts.get(&new_id).cloned()) {
            self.load_part_into_form(&new_id, &part);
        }
        Ok(new_id)
    }

    pub fn commit_delete_part(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        part_id: &str,
    ) -> Result<bool, String> {
        let _ = self.commit_any_pending_scrub(project);
        let (rel, source, generation) = self.ensure_loaded_working_copy(project)?;
        let next_source = remove_character_part_in_hson(
            &source,
            generation,
            &self.session.hson_backend,
            self.session.schema_bundles(),
            &rel,
            part_id,
        )?;
        if self.editing_part_id.as_deref() == Some(part_id) {
            self.editing_part_id = None;
        }
        let applied = project.apply_hson_edit(&rel, None, next_source)?;
        if applied {
            self.refresh_after_session_mutation(
                project,
                preview,
                true,
                Some(format!("Removed part `{part_id}`")),
            );
        }
        Ok(applied)
    }

    pub fn commit_bulk_clear_slots(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
    ) -> Result<usize, String> {
        let _ = self.commit_any_pending_scrub(project);
        let (rel, initial_source, generation) = self.ensure_loaded_working_copy(project)?;
        let parsed = CharacterDocument::parse(&initial_source)?;
        let mut working = initial_source.clone();
        let mut added = 0usize;
        for slot in &parsed.slots {
            let trimmed = slot.trim();
            if trimmed.is_empty() {
                continue;
            }
            let expr_name = format!("clear/{trimmed}");
            if parsed.expressions.contains_key(&expr_name) {
                continue;
            }
            let clear_expr = CharacterExpressionDoc {
                slot: Some(trimmed.to_string()),
                parts: Vec::new(),
                expressions: Vec::new(),
            };
            working = upsert_raw_hson_map_entry(
                &working,
                generation,
                &["expressions"],
                &expr_name,
                true,
                &format_new_expression_entry_hson(&clear_expr),
            )?;
            added += 1;
        }
        if added > 0 {
            project.apply_hson_edit(&rel, None, working)?;
            self.refresh_after_session_mutation(
                project,
                preview,
                true,
                Some(format!("Generated {added} slot clear expression(s)")),
            );
        }
        Ok(added)
    }

    pub fn commit_bulk_add_textures(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        texture_ids: &[String],
    ) -> Result<usize, String> {
        let _ = self.commit_any_pending_scrub(project);
        let (rel, initial_source, generation) = self.ensure_loaded_working_copy(project)?;
        let mut sim_doc = CharacterDocument::parse(&initial_source)?;
        let before_keys: std::collections::BTreeSet<String> =
            sim_doc.parts.keys().cloned().collect();
        let slot = {
            let s = self.part_slot.trim();
            (!s.is_empty()).then(|| s.to_string())
        };
        let had_slot = slot
            .as_deref()
            .is_none_or(|s| sim_doc.slots.iter().any(|existing| existing == s));
        let added =
            sim_doc.bulk_add_parts_from_textures(texture_ids, slot.as_deref(), self.part_layer_val);
        if added == 0 {
            return Ok(0);
        }
        let mut working = initial_source;
        if let Some(ref s) = slot
            && !had_slot
        {
            let cur_len = CharacterDocument::parse(&working)
                .map(|d| d.slots.len())
                .unwrap_or(0);
            working = apply_character_hson_ops_to_source(
                &working,
                generation,
                &self.session.hson_backend,
                self.session.schema_bundles(),
                &rel,
                &[CharacterBatchOp::Write {
                    path: PropertyPath::field("slots"),
                    schema: char_string_list_schema("slots", "Slots"),
                    write: LeafWrite::InsertListItem {
                        index: Some(cur_len),
                        value: PropertyLiteral::String(s.clone()),
                    },
                }],
            )
            .map_err(|e| e.to_string())?;
        }
        for (pid, part) in &sim_doc.parts {
            if !before_keys.contains(pid) {
                working = upsert_raw_hson_map_entry(
                    &working,
                    generation,
                    &["parts"],
                    pid,
                    true,
                    &format_new_part_entry_hson(part),
                )?;
            }
        }
        project.apply_hson_edit(&rel, None, working)?;
        self.refresh_after_session_mutation(
            project,
            preview,
            true,
            Some(format!("Bulk-added {added} part(s) from matching textures")),
        );
        Ok(added)
    }

    // -----------------------------------------------------------------------
    // 4. Expressions Lossless Commits
    // -----------------------------------------------------------------------

    pub fn commit_add_expression(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        name: &str,
    ) -> Result<bool, String> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Ok(false);
        }
        let _ = self.commit_any_pending_scrub(project);
        let (rel, source, generation) = self.ensure_loaded_working_copy(project)?;
        if self
            .doc
            .as_ref()
            .is_some_and(|d| d.expressions.contains_key(trimmed))
        {
            return Ok(false);
        }
        let next_source = upsert_raw_hson_map_entry(
            &source,
            generation,
            &["expressions"],
            trimmed,
            true,
            &format_new_expression_entry_hson(&CharacterExpressionDoc::default()),
        )?;
        let applied = project.apply_hson_edit(&rel, None, next_source)?;
        if applied {
            self.refresh_after_session_mutation(
                project,
                preview,
                true,
                Some(format!("Created expression `{trimmed}`")),
            );
        }
        Ok(applied)
    }

    pub fn commit_pose_stack_as_expression(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        expr_name: &str,
        pose_stack: &[String],
    ) -> Result<String, String> {
        let _ = self.commit_any_pending_scrub(project);
        let (rel, source, generation) = self.ensure_loaded_working_copy(project)?;
        let mut sim_doc = CharacterDocument::parse(&source)?;
        let created = sim_doc.create_expression_from_pose_stack(expr_name, pose_stack)?;
        let expr_doc = sim_doc
            .expressions
            .get(&created)
            .ok_or_else(|| "missing composed expression".to_string())?;
        let next_source = upsert_raw_hson_map_entry(
            &source,
            generation,
            &["expressions"],
            &created,
            true,
            &format_new_expression_entry_hson(expr_doc),
        )?;
        project.apply_hson_edit(&rel, None, next_source)?;
        self.refresh_after_session_mutation(
            project,
            preview,
            true,
            Some(format!("Saved pose stack as expression `{created}`")),
        );
        Ok(created)
    }

    pub fn commit_rename_selected_expression(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
    ) -> Result<String, String> {
        let _ = self.commit_any_pending_scrub(project);
        let old_name = self
            .selected_expr
            .clone()
            .ok_or_else(|| "no expression selected".to_string())?;
        let new_name = self.expr_rename_input.trim().to_string();
        let (rel, source, generation) = self.ensure_loaded_working_copy(project)?;
        let next_source =
            rename_character_expression_in_hson(&source, generation, &old_name, &new_name)?;
        self.selected_expr = Some(new_name.clone());
        self.expr_rename_input = new_name.clone();
        self.pending_seed_expr_rename = true;
        project.apply_hson_edit(&rel, None, next_source)?;
        self.refresh_after_session_mutation(
            project,
            preview,
            true,
            Some(format!("Renamed expression `{old_name}` -> `{new_name}`")),
        );
        Ok(new_name)
    }

    pub fn commit_duplicate_selected_expression(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
    ) -> Result<String, String> {
        let _ = self.commit_any_pending_scrub(project);
        let src_name = self
            .selected_expr
            .clone()
            .ok_or_else(|| "no expression selected".to_string())?;
        let (rel, source, generation) = self.ensure_loaded_working_copy(project)?;
        let (next_source, new_name) = duplicate_character_map_entry_in_hson(
            &source,
            generation,
            "expressions",
            &src_name,
            None,
        )?;
        self.selected_expr = Some(new_name.clone());
        self.expr_rename_input = new_name.clone();
        self.pending_seed_expr_rename = true;
        project.apply_hson_edit(&rel, None, next_source)?;
        self.refresh_after_session_mutation(
            project,
            preview,
            true,
            Some(format!("Duplicated expression `{src_name}` -> `{new_name}`")),
        );
        Ok(new_name)
    }

    pub fn commit_delete_expression(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        expr_name: &str,
    ) -> Result<bool, String> {
        let _ = self.commit_any_pending_scrub(project);
        let (rel, source, generation) = self.ensure_loaded_working_copy(project)?;
        let next_source = remove_character_expression_in_hson(
            &source,
            generation,
            &self.session.hson_backend,
            self.session.schema_bundles(),
            &rel,
            expr_name,
        )?;
        let applied = project.apply_hson_edit(&rel, None, next_source)?;
        if applied {
            if self.selected_expr.as_deref() == Some(expr_name) {
                let next_sel = self
                    .doc
                    .as_ref()
                    .and_then(|d| d.expressions.keys().find(|k| k.as_str() != expr_name).cloned());
                self.selected_expr = next_sel.clone();
                self.expr_rename_input = next_sel.unwrap_or_default();
                self.pending_seed_expr_rename = true;
            }
            self.refresh_after_session_mutation(
                project,
                preview,
                true,
                Some(format!("Removed expression `{expr_name}`")),
            );
        }
        Ok(applied)
    }

    pub fn commit_toggle_basis_expression(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        expr_name: &str,
    ) -> Result<bool, SessionError> {
        let (_, source, _) = self
            .ensure_loaded_working_copy(project)
            .map_err(SessionError::InvalidWrite)?;
        let basis_info = hson::parse_spanned(&source).ok().and_then(|sp| {
            let seq = sp.root.as_map()?.get_value("basis")?.as_seq()?;
            let pos = seq
                .elements
                .iter()
                .position(|el| el.value.as_str() == Some(expr_name));
            Some((seq.len(), pos))
        });
        let write = match basis_info {
            Some((_, Some(idx))) => LeafWrite::RemoveListItem {
                index: idx,
                expected_item_id: None,
            },
            Some((len, None)) => LeafWrite::InsertListItem {
                index: Some(len),
                value: PropertyLiteral::String(expr_name.to_string()),
            },
            None => LeafWrite::SetLiteral(PropertyLiteral::List(vec![PropertyLiteral::String(
                expr_name.to_string(),
            )])),
        };
        self.apply_session_write(
            project,
            preview,
            PropertyPath::field("basis"),
            char_string_list_schema("basis", "Basis"),
            write,
            true,
            Some(format!("Updated basis for `{expr_name}`")),
        )
    }

    pub fn commit_toggle_default_expression(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        expr_name: &str,
    ) -> Result<bool, SessionError> {
        let (rel, source, _) = self
            .ensure_loaded_working_copy(project)
            .map_err(SessionError::InvalidWrite)?;
        let preferred = if prefers_camel_case_hson(&source) {
            "defaultExpression"
        } else {
            "default_expression"
        };
        let path = resolve_character_root_alias_path(
            &source,
            preferred,
            &["defaultExpression", "default_expression"],
        );
        let already_default = self
            .doc
            .as_ref()
            .is_some_and(|d| d.default_expression.as_deref() == Some(expr_name));
        if already_default {
            let addr = character_property_address(&rel, path);
            let rep = self.session.revert_to_default(
                project,
                &addr,
                &char_string_prop_schema(preferred, "Default Expression"),
                None,
                None,
            )?;
            self.refresh_after_session_mutation(
                project,
                preview,
                true,
                Some(format!("Cleared default_expression `{expr_name}`")),
            );
            Ok(rep.changed)
        } else {
            self.apply_session_write(
                project,
                preview,
                path,
                char_string_prop_schema(preferred, "Default Expression"),
                LeafWrite::SetLiteral(PropertyLiteral::String(expr_name.to_string())),
                true,
                Some(format!("Set default_expression = `{expr_name}`")),
            )
        }
    }

    pub fn commit_set_expr_clear_slot(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        expr_name: &str,
        slot: Option<String>,
    ) -> Result<bool, String> {
        let (_, source, _) = self.ensure_loaded_working_copy(project)?;
        let is_shorthand_seq = hson::parse_spanned(&source)
            .ok()
            .and_then(|sp| {
                sp.root
                    .as_map()?
                    .get_value("expressions")?
                    .as_map()?
                    .get_value(expr_name)
                    .map(|v| v.as_seq().is_some())
            })
            .unwrap_or(false);
        if is_shorthand_seq {
            let (rel, src, generation) = self.ensure_loaded_working_copy(project)?;
            let mut expr_doc = self
                .doc
                .as_ref()
                .and_then(|d| d.expressions.get(expr_name).cloned())
                .unwrap_or_default();
            expr_doc.slot = slot;
            if expr_doc.slot.is_some() {
                expr_doc.parts.clear();
                expr_doc.expressions.clear();
            }
            let next = upsert_raw_hson_map_entry(
                &src,
                generation,
                &["expressions"],
                expr_name,
                true,
                &format_new_expression_entry_hson(&expr_doc),
            )?;
            let applied = project.apply_hson_edit(&rel, None, next)?;
            if applied {
                self.refresh_after_session_mutation(
                    project,
                    preview,
                    true,
                    Some(format!("Updated expression `{expr_name}`")),
                );
            }
            return Ok(applied);
        }

        let slot_path = PropertyPath::new(vec![
            PathSegment::Field("expressions".into()),
            PathSegment::MapKey(expr_name.into()),
            PathSegment::Field("slot".into()),
        ]);
        let parts_path = PropertyPath::new(vec![
            PathSegment::Field("expressions".into()),
            PathSegment::MapKey(expr_name.into()),
            PathSegment::Field("parts".into()),
        ]);
        let nested_path = PropertyPath::new(vec![
            PathSegment::Field("expressions".into()),
            PathSegment::MapKey(expr_name.into()),
            PathSegment::Field("expressions".into()),
        ]);
        let mut ops = Vec::new();
        if let Some(s) = slot {
            ops.push(CharacterBatchOp::Write {
                path: slot_path,
                schema: char_string_prop_schema("slot", "Slot"),
                write: LeafWrite::SetLiteral(PropertyLiteral::String(s)),
            });
            ops.push(CharacterBatchOp::Write {
                path: parts_path,
                schema: char_string_list_schema("parts", "Parts"),
                write: LeafWrite::SetLiteral(PropertyLiteral::List(Vec::new())),
            });
            ops.push(CharacterBatchOp::RevertIfPresent {
                path: nested_path,
                schema: char_string_list_schema("expressions", "Sub-Expressions"),
            });
        } else {
            ops.push(CharacterBatchOp::RevertIfPresent {
                path: slot_path,
                schema: char_string_prop_schema("slot", "Slot"),
            });
        }
        self.commit_batch_ops(
            project,
            preview,
            &ops,
            format!("Updated expression `{expr_name}`"),
        )
    }

    pub fn commit_toggle_expr_part(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        expr_name: &str,
        part_id: &str,
    ) -> Result<bool, String> {
        let (_, source, _) = self.ensure_loaded_working_copy(project)?;
        let spanned = hson::parse_spanned(&source).map_err(|e| e.to_string())?;
        let Some(expr_val) = spanned
            .root
            .as_map()
            .and_then(|m| m.get_value("expressions"))
            .and_then(|v| v.as_map())
            .and_then(|m| m.get_value(expr_name))
        else {
            return Ok(false);
        };

        let mut ops = Vec::new();
        if let Some(seq) = expr_val.as_seq() {
            let expr_path = PropertyPath::new(vec![
                PathSegment::Field("expressions".into()),
                PathSegment::MapKey(expr_name.into()),
            ]);
            if let Some(pos) = seq
                .elements
                .iter()
                .position(|el| el.value.as_str() == Some(part_id))
            {
                ops.push(CharacterBatchOp::Write {
                    path: expr_path,
                    schema: char_string_list_schema("parts", "Parts"),
                    write: LeafWrite::RemoveListItem {
                        index: pos,
                        expected_item_id: None,
                    },
                });
            } else {
                ops.push(CharacterBatchOp::Write {
                    path: expr_path,
                    schema: char_string_list_schema("parts", "Parts"),
                    write: LeafWrite::InsertListItem {
                        index: Some(seq.len()),
                        value: PropertyLiteral::String(part_id.to_string()),
                    },
                });
            }
        } else if let Some(em) = expr_val.as_map() {
            let parts_path = PropertyPath::new(vec![
                PathSegment::Field("expressions".into()),
                PathSegment::MapKey(expr_name.into()),
                PathSegment::Field("parts".into()),
            ]);
            if let Some(seq) = em.get_value("parts").and_then(|v| v.as_seq()) {
                if let Some(pos) = seq
                    .elements
                    .iter()
                    .position(|el| el.value.as_str() == Some(part_id))
                {
                    ops.push(CharacterBatchOp::Write {
                        path: parts_path,
                        schema: char_string_list_schema("parts", "Parts"),
                        write: LeafWrite::RemoveListItem {
                            index: pos,
                            expected_item_id: None,
                        },
                    });
                } else {
                    ops.push(CharacterBatchOp::RevertIfPresent {
                        path: PropertyPath::new(vec![
                            PathSegment::Field("expressions".into()),
                            PathSegment::MapKey(expr_name.into()),
                            PathSegment::Field("slot".into()),
                        ]),
                        schema: char_string_prop_schema("slot", "Slot"),
                    });
                    ops.push(CharacterBatchOp::Write {
                        path: parts_path,
                        schema: char_string_list_schema("parts", "Parts"),
                        write: LeafWrite::InsertListItem {
                            index: Some(seq.len()),
                            value: PropertyLiteral::String(part_id.to_string()),
                        },
                    });
                }
            } else {
                ops.push(CharacterBatchOp::RevertIfPresent {
                    path: PropertyPath::new(vec![
                        PathSegment::Field("expressions".into()),
                        PathSegment::MapKey(expr_name.into()),
                        PathSegment::Field("slot".into()),
                    ]),
                    schema: char_string_prop_schema("slot", "Slot"),
                });
                ops.push(CharacterBatchOp::Write {
                    path: parts_path,
                    schema: char_string_list_schema("parts", "Parts"),
                    write: LeafWrite::SetLiteral(PropertyLiteral::List(vec![
                        PropertyLiteral::String(part_id.to_string()),
                    ])),
                });
            }
        }
        self.commit_batch_ops(
            project,
            preview,
            &ops,
            format!("Updated expression `{expr_name}`"),
        )
    }

    pub fn commit_toggle_expr_nested(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        expr_name: &str,
        nested: &str,
    ) -> Result<bool, String> {
        let (_, source, _) = self.ensure_loaded_working_copy(project)?;
        let is_shorthand_seq = hson::parse_spanned(&source)
            .ok()
            .and_then(|sp| {
                sp.root
                    .as_map()?
                    .get_value("expressions")?
                    .as_map()?
                    .get_value(expr_name)
                    .map(|v| v.as_seq().is_some())
            })
            .unwrap_or(false);
        if is_shorthand_seq {
            let (rel, src, generation) = self.ensure_loaded_working_copy(project)?;
            let mut expr_doc = self
                .doc
                .as_ref()
                .and_then(|d| d.expressions.get(expr_name).cloned())
                .unwrap_or_default();
            expr_doc.slot = None;
            expr_doc.expressions.push(nested.to_string());
            let next = upsert_raw_hson_map_entry(
                &src,
                generation,
                &["expressions"],
                expr_name,
                true,
                &format_new_expression_entry_hson(&expr_doc),
            )?;
            let applied = project.apply_hson_edit(&rel, None, next)?;
            if applied {
                self.refresh_after_session_mutation(
                    project,
                    preview,
                    true,
                    Some(format!("Updated expression `{expr_name}`")),
                );
            }
            return Ok(applied);
        }

        let nested_path = PropertyPath::new(vec![
            PathSegment::Field("expressions".into()),
            PathSegment::MapKey(expr_name.into()),
            PathSegment::Field("expressions".into()),
        ]);
        let seq_info = hson::parse_spanned(&source).ok().and_then(|sp| {
            let seq = sp
                .root
                .as_map()?
                .get_value("expressions")?
                .as_map()?
                .get_value(expr_name)?
                .as_map()?
                .get_value("expressions")?
                .as_seq()?;
            let pos = seq
                .elements
                .iter()
                .position(|el| el.value.as_str() == Some(nested));
            Some((seq.len(), pos))
        });
        let mut ops = vec![CharacterBatchOp::RevertIfPresent {
            path: PropertyPath::new(vec![
                PathSegment::Field("expressions".into()),
                PathSegment::MapKey(expr_name.into()),
                PathSegment::Field("slot".into()),
            ]),
            schema: char_string_prop_schema("slot", "Slot"),
        }];
        let write = match seq_info {
            Some((_, Some(idx))) => LeafWrite::RemoveListItem {
                index: idx,
                expected_item_id: None,
            },
            Some((len, None)) => LeafWrite::InsertListItem {
                index: Some(len),
                value: PropertyLiteral::String(nested.to_string()),
            },
            None => LeafWrite::SetLiteral(PropertyLiteral::List(vec![PropertyLiteral::String(
                nested.to_string(),
            )])),
        };
        ops.push(CharacterBatchOp::Write {
            path: nested_path,
            schema: char_string_list_schema("expressions", "Sub-Expressions"),
            write,
        });
        self.commit_batch_ops(
            project,
            preview,
            &ops,
            format!("Updated expression `{expr_name}`"),
        )
    }

    // -----------------------------------------------------------------------
    // 5. Motions & Transitions Lossless Commits / Live Scrubs
    // -----------------------------------------------------------------------

    pub fn edit_motion_speed(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        speed: f64,
        committed: bool,
    ) -> Result<bool, SessionError> {
        let clamped = speed.clamp(0.01, 16.0);
        self.motion_speed_val = clamped as f32;
        let Some(motion_id) = self.editing_motion_id.clone() else {
            self.controls_dirty = true;
            return Ok(false);
        };
        let (_, source, _) = self
            .ensure_loaded_working_copy(project)
            .map_err(SessionError::InvalidWrite)?;
        // Only scrub in-place when `motions[motion_id]` is already a `.{ ... }` map entry.
        let is_map_entry = hson::parse_spanned(&source)
            .ok()
            .and_then(|sp| {
                sp.root
                    .as_map()?
                    .get_value("motions")?
                    .as_map()?
                    .get_value(&motion_id)
                    .map(|v| v.as_map().is_some())
            })
            .unwrap_or(false);
        if !is_map_entry {
            self.controls_dirty = true;
            return Ok(false);
        }
        let path = PropertyPath::new(vec![
            PathSegment::Field("motions".into()),
            PathSegment::MapKey(motion_id.clone()),
            PathSegment::Field("speed".into()),
        ]);
        self.apply_session_write(
            project,
            preview,
            path,
            motion_speed_schema(),
            LeafWrite::SetLiteral(PropertyLiteral::float(clamped)),
            committed,
            Some(format!("Updated motion `{motion_id}` speed = {clamped:.2}x")),
        )
    }

    pub fn commit_upsert_motion_from_form(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
    ) -> Result<String, String> {
        let _ = self.commit_any_pending_scrub(project);
        let id = self.motion_id.trim().to_string();
        if id.is_empty() {
            return Err("Enter a motion ID before saving".into());
        }
        let clip_raw = self.motion_clip.trim();
        let resolved_clip = if clip_raw.is_empty() {
            id.clone()
        } else {
            clip_raw.to_string()
        };
        let speed = self.motion_speed_val.clamp(0.01, 16.0);
        let looped = self.motion_looped;
        let layout = self.motion_layout.clone();

        let (rel, initial_source, generation) = self.ensure_loaded_working_copy(project)?;
        let existing_is_map = hson::parse_spanned(&initial_source)
            .ok()
            .and_then(|sp| {
                sp.root
                    .as_map()?
                    .get_value("motions")?
                    .as_map()?
                    .get_value(&id)
                    .map(|v| v.as_map().is_some())
            })
            .unwrap_or(false);

        let mut working = if existing_is_map {
            let sub = |f: &str| {
                PropertyPath::new(vec![
                    PathSegment::Field("motions".into()),
                    PathSegment::MapKey(id.clone()),
                    PathSegment::Field(f.into()),
                ])
            };
            let mut ops = vec![
                CharacterBatchOp::Write {
                    path: sub("clip"),
                    schema: char_string_prop_schema("clip", "Clip"),
                    write: LeafWrite::SetLiteral(PropertyLiteral::String(resolved_clip)),
                },
                CharacterBatchOp::Write {
                    path: sub("looped"),
                    schema: char_bool_prop_schema("looped", "Looped"),
                    write: LeafWrite::SetLiteral(PropertyLiteral::Bool(looped)),
                },
            ];
            let spd_path = sub("speed");
            if (speed - 1.0).abs() > 1e-4 || is_character_hson_path_present(&initial_source, &spd_path)
            {
                ops.push(CharacterBatchOp::Write {
                    path: spd_path,
                    schema: motion_speed_schema(),
                    write: LeafWrite::SetLiteral(PropertyLiteral::float(f64::from(speed))),
                });
            }
            let lay_path = sub("layout");
            if let Some(ref lay) = layout
                && !lay.trim().is_empty()
            {
                let w = enum_write_preserving_style(&initial_source, &lay_path, lay);
                ops.push(CharacterBatchOp::Write {
                    path: lay_path,
                    schema: char_string_prop_schema("layout", "Layout"),
                    write: w,
                });
            } else {
                ops.push(CharacterBatchOp::RevertIfPresent {
                    path: lay_path,
                    schema: char_string_prop_schema("layout", "Layout"),
                });
            }
            apply_character_hson_ops_to_source(
                &initial_source,
                generation,
                &self.session.hson_backend,
                self.session.schema_bundles(),
                &rel,
                &ops,
            )
            .map_err(|e| e.to_string())?
        } else {
            let mut motion = self
                .doc
                .as_ref()
                .and_then(|d| d.motions.get(&id).cloned())
                .unwrap_or_else(CharacterMotionDoc::default);
            motion.clip = resolved_clip;
            motion.looped = looped;
            motion.speed = speed;
            motion.layout = layout;
            upsert_raw_hson_map_entry(
                &initial_source,
                generation,
                &["motions"],
                &id,
                false,
                &format_new_motion_entry_hson(&motion),
            )?
        };

        let parsed_after = CharacterDocument::parse(&working)?;
        if parsed_after.default_motion.is_none() && parsed_after.motions.len() == 1 {
            let def_key = if prefers_camel_case_hson(&working) {
                "defaultMotion"
            } else {
                "default_motion"
            };
            working = apply_character_hson_ops_to_source(
                &working,
                generation,
                &self.session.hson_backend,
                self.session.schema_bundles(),
                &rel,
                &[CharacterBatchOp::Write {
                    path: PropertyPath::field(def_key),
                    schema: char_string_prop_schema(def_key, "Default Motion"),
                    write: LeafWrite::SetLiteral(PropertyLiteral::String(id.clone())),
                }],
            )
            .map_err(|e| e.to_string())?;
        }

        self.editing_motion_id = Some(id.clone());
        if working != initial_source {
            project.apply_hson_edit(&rel, None, working)?;
            self.refresh_after_session_mutation(
                project,
                preview,
                true,
                Some(format!("Saved motion `{id}`")),
            );
        }
        Ok(id)
    }

    pub fn commit_toggle_default_motion(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        motion_id: &str,
    ) -> Result<bool, SessionError> {
        let (rel, source, _) = self
            .ensure_loaded_working_copy(project)
            .map_err(SessionError::InvalidWrite)?;
        let preferred = if prefers_camel_case_hson(&source) {
            "defaultMotion"
        } else {
            "default_motion"
        };
        let path = resolve_character_root_alias_path(
            &source,
            preferred,
            &["defaultMotion", "default_motion"],
        );
        let already = self
            .doc
            .as_ref()
            .is_some_and(|d| d.default_motion.as_deref() == Some(motion_id));
        if already {
            let addr = character_property_address(&rel, path);
            let rep = self.session.revert_to_default(
                project,
                &addr,
                &char_string_prop_schema(preferred, "Default Motion"),
                None,
                None,
            )?;
            self.refresh_after_session_mutation(
                project,
                preview,
                true,
                Some(format!("Cleared default_motion `{motion_id}`")),
            );
            Ok(rep.changed)
        } else {
            self.apply_session_write(
                project,
                preview,
                path,
                char_string_prop_schema(preferred, "Default Motion"),
                LeafWrite::SetLiteral(PropertyLiteral::String(motion_id.to_string())),
                true,
                Some(format!("Set default_motion = `{motion_id}`")),
            )
        }
    }

    pub fn commit_delete_motion(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        motion_id: &str,
    ) -> Result<bool, String> {
        let (_, source, _) = self.ensure_loaded_working_copy(project)?;
        let mut ops = Vec::new();
        for def_key in ["defaultMotion", "default_motion"] {
            let p = PropertyPath::field(def_key);
            if self
                .doc
                .as_ref()
                .is_some_and(|d| d.default_motion.as_deref() == Some(motion_id))
                && is_character_hson_path_present(&source, &p)
            {
                ops.push(CharacterBatchOp::RevertIfPresent {
                    path: p,
                    schema: char_string_prop_schema(def_key, "Default Motion"),
                });
            }
        }
        ops.push(CharacterBatchOp::Write {
            path: PropertyPath::field("motions"),
            schema: PropertySchema::new(
                "motions",
                ValueDomain::Map {
                    key_subtype: PropertySubType::None,
                    value: Box::new(PropertySchema::new(
                        "motion",
                        ValueDomain::Struct(StructSchemaRef::from("CharacterMotionDefinition")),
                    )),
                },
            ),
            write: LeafWrite::RemoveMapEntry {
                key: motion_id.to_string(),
            },
        });
        if self.editing_motion_id.as_deref() == Some(motion_id) {
            self.reset_motion_form();
        }
        self.commit_batch_ops(
            project,
            preview,
            &ops,
            format!("Removed motion `{motion_id}`"),
        )
    }

    pub fn commit_add_transition_from_form(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
    ) -> Result<bool, String> {
        let from = self.trans_from.trim().to_string();
        let to = self.trans_to.trim().to_string();
        let clip = self.trans_clip.trim().to_string();
        if from.is_empty() || to.is_empty() || clip.is_empty() {
            return Err("Fill From, To, and Clip before adding a transition rule".into());
        }
        let rule = CharacterTransitionDoc {
            from: from.clone(),
            to: to.clone(),
            clip: clip.clone(),
            entry_fade_ms: self.trans_entry_fade_val,
            exit_fade_ms: self.trans_exit_fade_val,
        };
        let (_, source, _) = self.ensure_loaded_working_copy(project)?;
        let camel = prefers_camel_case_hson(&source);
        let existing_idx = self.doc.as_ref().and_then(|d| {
            d.transitions
                .iter()
                .position(|t| t.from == from && t.to == to)
        });

        let mut ops = Vec::new();
        if let Some(idx) = existing_idx {
            let item_field = |f: &str| {
                PropertyPath::new(vec![
                    PathSegment::Field("transitions".into()),
                    PathSegment::ListIndex(idx),
                    PathSegment::Field(f.into()),
                ])
            };
            ops.push(CharacterBatchOp::Write {
                path: item_field("clip"),
                schema: char_string_prop_schema("clip", "Transition Clip"),
                write: LeafWrite::SetLiteral(PropertyLiteral::String(clip)),
            });
            let entry_key = if is_character_hson_path_present(&source, &item_field("entry_fade_ms")) {
                "entry_fade_ms"
            } else if camel {
                "entryFadeMs"
            } else {
                "entry_fade_ms"
            };
            if let Some(ms) = rule.entry_fade_ms {
                ops.push(CharacterBatchOp::Write {
                    path: item_field(entry_key),
                    schema: transition_fade_ms_schema(entry_key, "Entry Fade"),
                    write: LeafWrite::SetLiteral(PropertyLiteral::int(i64::from(ms))),
                });
            } else {
                ops.push(CharacterBatchOp::RevertIfPresent {
                    path: item_field(entry_key),
                    schema: transition_fade_ms_schema(entry_key, "Entry Fade"),
                });
            }
            let exit_key = if is_character_hson_path_present(&source, &item_field("exit_fade_ms")) {
                "exit_fade_ms"
            } else if camel {
                "exitFadeMs"
            } else {
                "exit_fade_ms"
            };
            if let Some(ms) = rule.exit_fade_ms {
                ops.push(CharacterBatchOp::Write {
                    path: item_field(exit_key),
                    schema: transition_fade_ms_schema(exit_key, "Exit Fade"),
                    write: LeafWrite::SetLiteral(PropertyLiteral::int(i64::from(ms))),
                });
            } else {
                ops.push(CharacterBatchOp::RevertIfPresent {
                    path: item_field(exit_key),
                    schema: transition_fade_ms_schema(exit_key, "Exit Fade"),
                });
            }
        } else {
            let lit = transition_doc_to_literal(&rule, camel);
            let list_schema = PropertySchema::new(
                "transitions",
                ValueDomain::List {
                    item: Box::new(PropertySchema::new(
                        "rule",
                        ValueDomain::Struct(StructSchemaRef::from("CharacterTransitionRule")),
                    )),
                    min_len: None,
                    max_len: None,
                },
            );
            let cur_len = self.doc.as_ref().map_or(0, |d| d.transitions.len());
            let write = if is_character_hson_path_present(&source, &PropertyPath::field("transitions"))
            {
                LeafWrite::InsertListItem {
                    index: Some(cur_len),
                    value: lit,
                }
            } else {
                LeafWrite::SetLiteral(PropertyLiteral::List(vec![lit]))
            };
            ops.push(CharacterBatchOp::Write {
                path: PropertyPath::field("transitions"),
                schema: list_schema,
                write,
            });
        }

        let changed = self.commit_batch_ops(
            project,
            preview,
            &ops,
            format!("Added transition `{from}` -> `{to}`"),
        )?;
        if changed {
            self.trans_clip.clear();
            self.trans_entry_fade_val = None;
            self.trans_exit_fade_val = None;
            self.pending_seed_transition = true;
            self.controls_dirty = true;
        }
        Ok(changed)
    }

    pub fn commit_delete_transition(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        index: usize,
    ) -> Result<bool, SessionError> {
        let list_schema = PropertySchema::new(
            "transitions",
            ValueDomain::List {
                item: Box::new(PropertySchema::new(
                    "rule",
                    ValueDomain::Struct(StructSchemaRef::from("CharacterTransitionRule")),
                )),
                min_len: None,
                max_len: None,
            },
        );
        self.apply_session_write(
            project,
            preview,
            PropertyPath::field("transitions"),
            list_schema,
            LeafWrite::RemoveListItem {
                index,
                expected_item_id: None,
            },
            true,
            Some(format!("Removed transition rule #{index}")),
        )
    }

    // -----------------------------------------------------------------------
    // 6. 3D glTF & Video Lossless Scrubs & Commits
    // -----------------------------------------------------------------------

    pub fn commit_gltf_model_path(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        model_rel: &str,
    ) -> Result<bool, SessionError> {
        let trimmed = model_rel.trim();
        self.gltf_model_input = trimmed.to_string();
        let (_, source, _) = self
            .ensure_loaded_working_copy(project)
            .map_err(SessionError::InvalidWrite)?;
        let path = resolve_mode_scoped_field_path(&source, ActorKind::Gltf, "model", &[]);
        self.apply_session_write(
            project,
            preview,
            path,
            char_string_prop_schema("model", "3D Model"),
            LeafWrite::SetLiteral(PropertyLiteral::String(trimmed.to_string())),
            true,
            Some(format!("Updated 3D model path to `{trimmed}`")),
        )
    }

    pub fn edit_gltf_camera_dist(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        dist: f64,
        committed: bool,
    ) -> Result<bool, SessionError> {
        let clamped = dist.clamp(0.05, 100.0);
        self.gltf_cam_dist = format!("{clamped}");
        let (_, source, _) = self
            .ensure_loaded_working_copy(project)
            .map_err(SessionError::InvalidWrite)?;
        let path = resolve_gltf_camera_field_path(&source, "distance", &[]);
        self.apply_session_write(
            project,
            preview,
            path,
            gltf_cam_dist_schema(),
            LeafWrite::SetLiteral(PropertyLiteral::float(clamped)),
            committed,
            Some(format!("Updated 3D camera distance = {clamped:.2}")),
        )
    }

    pub fn edit_gltf_camera_fov(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        fov: f64,
        committed: bool,
    ) -> Result<bool, SessionError> {
        let clamped = fov.clamp(1.0, 175.0);
        self.gltf_cam_fov = format!("{clamped}");
        let (_, source, _) = self
            .ensure_loaded_working_copy(project)
            .map_err(SessionError::InvalidWrite)?;
        let preferred = if prefers_camel_case_hson(&source) {
            "fovDeg"
        } else {
            "fov_deg"
        };
        let path = resolve_gltf_camera_field_path(&source, preferred, &["fovDeg", "fov_deg", "fov"]);
        self.apply_session_write(
            project,
            preview,
            path,
            gltf_cam_fov_schema(),
            LeafWrite::SetLiteral(PropertyLiteral::float(clamped)),
            committed,
            Some(format!("Updated 3D camera FOV = {clamped:.1}°")),
        )
    }

    pub fn edit_gltf_camera_light(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        light: f64,
        committed: bool,
    ) -> Result<bool, SessionError> {
        let clamped = light.clamp(0.0, 100.0);
        self.gltf_cam_light = format!("{clamped}");
        let (_, source, _) = self
            .ensure_loaded_working_copy(project)
            .map_err(SessionError::InvalidWrite)?;
        let preferred = if prefers_camel_case_hson(&source) {
            "lightIntensity"
        } else {
            "light_intensity"
        };
        let path = resolve_gltf_camera_field_path(
            &source,
            preferred,
            &["lightIntensity", "light_intensity"],
        );
        self.apply_session_write(
            project,
            preview,
            path,
            gltf_cam_light_schema(),
            LeafWrite::SetLiteral(PropertyLiteral::float(clamped)),
            committed,
            Some(format!("Updated 3D camera light = {clamped:.2}")),
        )
    }

    pub fn edit_gltf_camera_look_axis(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        axis: u8,
        value: f64,
        committed: bool,
    ) -> Result<bool, SessionError> {
        let mut cur = self
            .doc
            .as_ref()
            .map(|d| d.gltf.camera.look_at)
            .unwrap_or([0.0, 1.0, 0.0]);
        let idx = usize::from(axis.min(2));
        cur[idx] = value as f32;
        self.gltf_cam_look_x = format!("{}", cur[0]);
        self.gltf_cam_look_y = format!("{}", cur[1]);
        self.gltf_cam_look_z = format!("{}", cur[2]);

        let (_, source, _) = self
            .ensure_loaded_working_copy(project)
            .map_err(SessionError::InvalidWrite)?;
        let preferred = if prefers_camel_case_hson(&source) {
            "lookAt"
        } else {
            "look_at"
        };
        let path = resolve_gltf_camera_field_path(&source, preferred, &["lookAt", "look_at"]);
        let full = vec![
            NumericLiteral::Float(f64::from(cur[0])),
            NumericLiteral::Float(f64::from(cur[1])),
            NumericLiteral::Float(f64::from(cur[2])),
        ];
        let write = self.build_sequence_write(
            &source,
            &path,
            full,
            ChannelMask::for_channel(axis.min(2)),
            false,
        );
        self.apply_session_write(
            project,
            preview,
            path,
            gltf_cam_look_at_schema(),
            write,
            committed,
            Some("Updated 3D camera look-at target".into()),
        )
    }

    pub fn edit_gltf_camera_offset_axis(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        axis: u8,
        value: f64,
        committed: bool,
    ) -> Result<bool, SessionError> {
        let mut cur = self
            .doc
            .as_ref()
            .map(|d| d.gltf.camera.offset)
            .unwrap_or([0.0, 0.0]);
        let idx = usize::from(axis.min(1));
        cur[idx] = value as f32;
        self.gltf_cam_off_x = format!("{}", cur[0]);
        self.gltf_cam_off_y = format!("{}", cur[1]);

        let (_, source, _) = self
            .ensure_loaded_working_copy(project)
            .map_err(SessionError::InvalidWrite)?;
        let path = resolve_gltf_camera_field_path(&source, "offset", &[]);
        let full = vec![
            NumericLiteral::Float(f64::from(cur[0])),
            NumericLiteral::Float(f64::from(cur[1])),
        ];
        let write = self.build_sequence_write(
            &source,
            &path,
            full,
            ChannelMask::for_channel(axis.min(1)),
            false,
        );
        self.apply_session_write(
            project,
            preview,
            path,
            gltf_cam_offset_schema(),
            write,
            committed,
            Some("Updated 3D camera framing offset".into()),
        )
    }

    pub fn edit_gltf_camera_resolution_axis(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        axis: u8,
        value: u32,
        committed: bool,
    ) -> Result<bool, SessionError> {
        let mut cur = self
            .doc
            .as_ref()
            .map(|d| d.gltf.camera.resolution)
            .unwrap_or([1024, 1024]);
        let idx = usize::from(axis.min(1));
        cur[idx] = value.clamp(16, 8192);
        self.gltf_cam_res_w = cur[0].to_string();
        self.gltf_cam_res_h = cur[1].to_string();

        let (_, source, _) = self
            .ensure_loaded_working_copy(project)
            .map_err(SessionError::InvalidWrite)?;
        let path = resolve_gltf_camera_field_path(&source, "resolution", &[]);
        let full = vec![
            NumericLiteral::UInt(u64::from(cur[0])),
            NumericLiteral::UInt(u64::from(cur[1])),
        ];
        let write = self.build_sequence_write(
            &source,
            &path,
            full,
            ChannelMask::for_channel(axis.min(1)),
            false,
        );
        self.apply_session_write(
            project,
            preview,
            path,
            gltf_cam_resolution_schema(),
            write,
            committed,
            Some(format!("Updated 3D camera resolution = {}×{}", cur[0], cur[1])),
        )
    }

    pub fn commit_gltf_camera_preset(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        distance: f32,
        fov_deg: f32,
        look_y: f32,
    ) -> Result<bool, String> {
        let (_, source, _) = self.ensure_loaded_working_copy(project)?;
        let camel = prefers_camel_case_hson(&source);
        let cur_look = self
            .doc
            .as_ref()
            .map(|d| d.gltf.camera.look_at)
            .unwrap_or([0.0, 1.0, 0.0]);
        let fov_path = resolve_gltf_camera_field_path(
            &source,
            if camel { "fovDeg" } else { "fov_deg" },
            &["fovDeg", "fov_deg", "fov"],
        );
        let look_path = resolve_gltf_camera_field_path(
            &source,
            if camel { "lookAt" } else { "look_at" },
            &["lookAt", "look_at"],
        );
        let look_mask = if is_character_hson_path_present(&source, &look_path) {
            ChannelMask::CH1
        } else {
            ChannelMask::RGB
        };
        let ops = vec![
            CharacterBatchOp::Write {
                path: resolve_gltf_camera_field_path(&source, "distance", &[]),
                schema: gltf_cam_dist_schema(),
                write: LeafWrite::SetLiteral(PropertyLiteral::float(f64::from(distance))),
            },
            CharacterBatchOp::Write {
                path: fov_path,
                schema: gltf_cam_fov_schema(),
                write: LeafWrite::SetLiteral(PropertyLiteral::float(f64::from(fov_deg))),
            },
            CharacterBatchOp::Write {
                path: look_path,
                schema: gltf_cam_look_at_schema(),
                write: LeafWrite::SetChannels(ChannelEdit::new(
                    look_mask,
                    vec![
                        NumericLiteral::Float(f64::from(cur_look[0])),
                        NumericLiteral::Float(f64::from(look_y)),
                        NumericLiteral::Float(f64::from(cur_look[2])),
                    ],
                )),
            },
        ];
        self.commit_batch_ops(
            project,
            preview,
            &ops,
            format!("Applied 3D camera framing (dist={distance}, fov={fov_deg})"),
        )
    }

    pub fn commit_gltf_shading_mode(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        want_toon: bool,
    ) -> Result<bool, String> {
        let _ = self.commit_any_pending_scrub(project);
        let (rel, source, generation) = self.ensure_loaded_working_copy(project)?;
        if let Some(doc) = self.doc.as_ref() {
            if doc.gltf.shading.is_toon() == want_toon {
                return Ok(false);
            }
            if let GltfShadingConfig::Toon(existing) = &doc.gltf.shading {
                self.gltf_last_toon_config = existing.clone();
            }
        }
        let shading_path = resolve_gltf_shading_base_path(&source);
        if want_toon {
            let next = ensure_gltf_toon_table_in_hson(&source, generation)?;
            let applied = project.apply_hson_edit(&rel, None, next)?;
            if applied {
                self.refresh_after_session_mutation(
                    project,
                    preview,
                    true,
                    Some("Switched 3D shading to Toon / Cel".into()),
                );
            }
            Ok(applied)
        } else if is_character_hson_path_present(&source, &shading_path) {
            self.commit_batch_ops(
                project,
                preview,
                &[CharacterBatchOp::RevertIfPresent {
                    path: shading_path,
                    schema: char_string_prop_schema("shading", "Shading"),
                }],
                "Switched 3D shading to PBR",
            )
        } else {
            Ok(false)
        }
    }

    /// Applies a Toon shading field edit (`outlineWidth`, `softness`, `shadeColor`, `outlineColor`)
    /// strictly inside [`PropertySession`]'s HSON transaction — promoting shorthand `"toon"` /
    /// `"cel"` (or absent `shading`) to `.{ kind: "toon", <field>: ... }` as part of the SAME
    /// `scrub_preview` / `commit` write so `cancel_scrub` (`Escape`) and 1-step `Cmd+Z` Undo
    /// restore the exact pre-edit shorthand byte-for-byte with 0 history eviction (Astra P1-07).
    #[allow(clippy::too_many_arguments)]
    fn apply_gltf_toon_field_session_write(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        field_name: &str,
        field_schema: PropertySchema,
        field_write_when_map: LeafWrite,
        field_literal_for_shorthand_record: PropertyLiteral,
        committed: bool,
        commit_log: Option<String>,
    ) -> Result<bool, SessionError> {
        if self
            .active_scrub_shorthand_toon_field
            .as_deref()
            .is_some_and(|prev| prev != field_name)
        {
            let _ = self.commit_any_pending_scrub(project);
        }

        let (_, source, _) = self
            .ensure_loaded_working_copy(project)
            .map_err(SessionError::InvalidWrite)?;
        let base_path = resolve_gltf_shading_base_path(&source);
        if !self.scrub_in_progress {
            let is_map = hson::parse_spanned(&source)
                .ok()
                .and_then(|sp| {
                    let mut cur = &sp.root;
                    for seg in base_path.segments() {
                        if let PathSegment::Field(k) = seg {
                            cur = cur.as_map()?.get_value(k)?;
                        }
                    }
                    Some(cur.as_map().is_some())
                })
                .unwrap_or(false);
            self.active_scrub_shorthand_toon_field = (!is_map).then(|| field_name.to_owned());
        }

        if self.active_scrub_shorthand_toon_field.as_deref() == Some(field_name) {
            let record = PropertyLiteral::Record(
                [
                    ("kind".to_owned(), PropertyLiteral::String("toon".to_owned())),
                    (field_name.to_owned(), field_literal_for_shorthand_record),
                ]
                .into_iter()
                .collect(),
            );
            self.apply_session_write(
                project,
                preview,
                base_path,
                gltf_toon_shading_record_schema(),
                LeafWrite::SetLiteral(record),
                committed,
                commit_log,
            )
        } else {
            let path = base_path.child_field(field_name);
            self.apply_session_write(
                project,
                preview,
                path,
                field_schema,
                field_write_when_map,
                committed,
                commit_log,
            )
        }
    }

    pub fn edit_gltf_toon_outline(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        outline: f64,
        committed: bool,
    ) -> Result<bool, SessionError> {
        let clamped = outline.clamp(0.0, 32.0);
        self.gltf_toon_outline_val = clamped as f32;
        self.gltf_last_toon_config.outline_width = clamped as f32;
        let lit = PropertyLiteral::float(clamped);
        self.apply_gltf_toon_field_session_write(
            project,
            preview,
            "outlineWidth",
            gltf_toon_outline_width_schema(),
            LeafWrite::SetLiteral(lit.clone()),
            lit,
            committed,
            Some(format!("Updated Toon outlineWidth = {clamped:.2}px")),
        )
    }

    pub fn edit_gltf_toon_softness(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        softness: f64,
        committed: bool,
    ) -> Result<bool, SessionError> {
        let clamped = softness.clamp(0.001, 1.0);
        self.gltf_toon_softness_val = clamped as f32;
        self.gltf_last_toon_config.softness = clamped as f32;
        let lit = PropertyLiteral::float(clamped);
        self.apply_gltf_toon_field_session_write(
            project,
            preview,
            "softness",
            gltf_toon_softness_schema(),
            LeafWrite::SetLiteral(lit.clone()),
            lit,
            committed,
            Some(format!("Updated Toon softness = {clamped:.3}")),
        )
    }

    pub fn edit_gltf_toon_rgb_color(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        field_name: &str,
        rgb: [f32; 3],
        changed_mask: ChannelMask,
        committed: bool,
    ) -> Result<bool, SessionError> {
        let mask = changed_mask & ChannelMask::RGB;
        if mask.is_empty() {
            return Ok(false);
        }
        let target_arr = if field_name == "outlineColor" {
            &mut self.gltf_toon_outline_rgb
        } else {
            &mut self.gltf_toon_shade_rgb
        };
        for ch in 0..3u8 {
            if mask.contains(ch) {
                target_arr[usize::from(ch)] = rgb[usize::from(ch)].clamp(0.0, 1.0);
            }
        }
        let cur_rgb = *target_arr;
        let (_, source, _) = self
            .ensure_loaded_working_copy(project)
            .map_err(SessionError::InvalidWrite)?;
        let base_path = resolve_gltf_shading_base_path(&source);
        let child_path = base_path.child_field(field_name);
        let full = vec![
            NumericLiteral::Float(f64::from(cur_rgb[0])),
            NumericLiteral::Float(f64::from(cur_rgb[1])),
            NumericLiteral::Float(f64::from(cur_rgb[2])),
        ];
        let map_write = self.build_sequence_write(&source, &child_path, full, mask, true);
        let record_list = PropertyLiteral::List(vec![
            PropertyLiteral::float(f64::from(cur_rgb[0])),
            PropertyLiteral::float(f64::from(cur_rgb[1])),
            PropertyLiteral::float(f64::from(cur_rgb[2])),
        ]);
        self.apply_gltf_toon_field_session_write(
            project,
            preview,
            field_name,
            gltf_toon_rgb_color_schema(field_name, field_name),
            map_write,
            record_list,
            committed,
            Some(format!("Updated Toon `{field_name}`")),
        )
    }

    pub fn commit_add_gltf_pose(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        pose_name: &str,
    ) -> Result<bool, String> {
        let trimmed = pose_name.trim();
        if trimmed.is_empty() {
            return Ok(false);
        }
        let _ = self.commit_any_pending_scrub(project);
        let (rel, source, generation) = self.ensure_loaded_working_copy(project)?;
        if self
            .doc
            .as_ref()
            .is_some_and(|d| d.gltf.poses.contains_key(trimmed))
        {
            return Ok(false);
        }
        let poses_path = resolve_poses_map_path(&source, ActorKind::Gltf);
        let map_keys: Vec<&str> = if poses_path.len() == 2 {
            vec!["gltf", "poses"]
        } else {
            vec!["poses"]
        };
        let next = upsert_raw_hson_map_entry(&source, generation, &map_keys, trimmed, false, ".{}")?;
        let applied = project.apply_hson_edit(&rel, None, next)?;
        if applied {
            self.refresh_after_session_mutation(
                project,
                preview,
                true,
                Some(format!("Created 3D glTF pose `{trimmed}`")),
            );
        }
        Ok(applied)
    }

    pub fn commit_delete_gltf_pose(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        pose_name: &str,
    ) -> Result<bool, String> {
        self.commit_delete_slotted_pose(project, preview, ActorKind::Gltf, pose_name)
    }

    pub fn edit_gltf_morph_weight(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        pose_name: &str,
        morph_name: &str,
        weight: f64,
        committed: bool,
    ) -> Result<bool, SessionError> {
        let clamped = weight.clamp(0.0, 1.0);
        let (rel, source, _) = self
            .ensure_loaded_working_copy(project)
            .map_err(SessionError::InvalidWrite)?;
        let poses_path = resolve_poses_map_path(&source, ActorKind::Gltf);
        let morph_path = poses_path
            .child(PathSegment::MapKey(pose_name.to_owned()))
            .child_field("morphs")
            .child(PathSegment::MapKey(morph_name.to_owned()));

        if committed && clamped <= 0.0005 {
            if self.scrub_in_progress {
                let _ = self.apply_session_write(
                    project,
                    preview,
                    morph_path,
                    gltf_morph_weight_schema(),
                    LeafWrite::SetLiteral(PropertyLiteral::float(0.0)),
                    true,
                    Some(format!("Cleared morph `{morph_name}` on pose `{pose_name}`")),
                );
                return Ok(true);
            }
            if !is_character_hson_path_present(&source, &morph_path) {
                return Ok(false);
            }
            let addr = character_property_address(&rel, morph_path);
            let rep = self.session.revert_to_default(
                project,
                &addr,
                &gltf_morph_weight_schema(),
                None,
                None,
            )?;
            self.refresh_after_session_mutation(
                project,
                preview,
                true,
                Some(format!("Cleared morph `{morph_name}` on pose `{pose_name}`")),
            );
            return Ok(rep.changed);
        }

        self.apply_session_write(
            project,
            preview,
            morph_path,
            gltf_morph_weight_schema(),
            LeafWrite::SetLiteral(PropertyLiteral::float(clamped)),
            committed,
            Some(format!(
                "Set morph `{morph_name}` = {clamped:.2} on pose `{pose_name}`"
            )),
        )
    }

    pub fn commit_toggle_gltf_node_visibility(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        pose_name: &str,
        node_name: &str,
        hide: bool,
    ) -> Result<bool, String> {
        let (_, source, _) = self.ensure_loaded_working_copy(project)?;
        let poses_path = resolve_poses_map_path(&source, ActorKind::Gltf);
        let pose_base = poses_path.child(PathSegment::MapKey(pose_name.to_owned()));
        let camel = prefers_camel_case_hson(&source);
        let show_key = if is_character_hson_path_present(&source, &pose_base.child_field("show_nodes"))
        {
            "show_nodes"
        } else if camel {
            "showNodes"
        } else {
            "show_nodes"
        };
        let hide_key = if is_character_hson_path_present(&source, &pose_base.child_field("hide_nodes"))
        {
            "hide_nodes"
        } else if camel {
            "hideNodes"
        } else {
            "hide_nodes"
        };
        let show_path = pose_base.child_field(show_key);
        let hide_path = pose_base.child_field(hide_key);

        let cur_pose = self
            .doc
            .as_ref()
            .and_then(|d| d.gltf.poses.get(pose_name).cloned())
            .ok_or_else(|| format!("3D pose `{pose_name}` not found"))?;

        let mut ops = Vec::new();
        if hide {
            if let Some(pos) = cur_pose.hide_nodes.iter().position(|n| n == node_name) {
                ops.push(CharacterBatchOp::Write {
                    path: hide_path,
                    schema: char_string_list_schema(hide_key, "Hide Nodes"),
                    write: LeafWrite::RemoveListItem {
                        index: pos,
                        expected_item_id: None,
                    },
                });
            } else {
                if let Some(spos) = cur_pose.show_nodes.iter().position(|n| n == node_name) {
                    ops.push(CharacterBatchOp::Write {
                        path: show_path,
                        schema: char_string_list_schema(show_key, "Show Nodes"),
                        write: LeafWrite::RemoveListItem {
                            index: spos,
                            expected_item_id: None,
                        },
                    });
                }
                let write = if is_character_hson_path_present(&source, &hide_path) {
                    LeafWrite::InsertListItem {
                        index: Some(cur_pose.hide_nodes.len()),
                        value: PropertyLiteral::String(node_name.to_owned()),
                    }
                } else {
                    LeafWrite::SetLiteral(PropertyLiteral::List(vec![PropertyLiteral::String(
                        node_name.to_owned(),
                    )]))
                };
                ops.push(CharacterBatchOp::Write {
                    path: hide_path,
                    schema: char_string_list_schema(hide_key, "Hide Nodes"),
                    write,
                });
            }
        } else if let Some(pos) = cur_pose.show_nodes.iter().position(|n| n == node_name) {
            ops.push(CharacterBatchOp::Write {
                path: show_path,
                schema: char_string_list_schema(show_key, "Show Nodes"),
                write: LeafWrite::RemoveListItem {
                    index: pos,
                    expected_item_id: None,
                },
            });
        } else {
            if let Some(hpos) = cur_pose.hide_nodes.iter().position(|n| n == node_name) {
                ops.push(CharacterBatchOp::Write {
                    path: hide_path,
                    schema: char_string_list_schema(hide_key, "Hide Nodes"),
                    write: LeafWrite::RemoveListItem {
                        index: hpos,
                        expected_item_id: None,
                    },
                });
            }
            let write = if is_character_hson_path_present(&source, &show_path) {
                LeafWrite::InsertListItem {
                    index: Some(cur_pose.show_nodes.len()),
                    value: PropertyLiteral::String(node_name.to_owned()),
                }
            } else {
                LeafWrite::SetLiteral(PropertyLiteral::List(vec![PropertyLiteral::String(
                    node_name.to_owned(),
                )]))
            };
            ops.push(CharacterBatchOp::Write {
                path: show_path,
                schema: char_string_list_schema(show_key, "Show Nodes"),
                write,
            });
        }

        self.commit_batch_ops(
            project,
            preview,
            &ops,
            format!("Updated node visibility for `{node_name}` on pose `{pose_name}`"),
        )
    }

    pub fn commit_upsert_video_pose_from_form(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
    ) -> Result<String, String> {
        let name = self.video_pose_name.trim().to_string();
        if name.is_empty() {
            return Err("Enter a pose name before saving a Video pose".into());
        }
        let clip = {
            let s = self.video_pose_clip.trim();
            (!s.is_empty()).then(|| s.to_string())
        };
        let motion = {
            let s = self.video_pose_motion.trim();
            (!s.is_empty()).then(|| s.to_string())
        };
        let (_, source, _) = self.ensure_loaded_working_copy(project)?;
        let poses_path = resolve_poses_map_path(&source, ActorKind::Video);
        let pose_base = poses_path.child(PathSegment::MapKey(name.clone()));

        let existing_is_map = hson::parse_spanned(&source)
            .ok()
            .and_then(|sp| {
                let mut cur = &sp.root;
                for seg in pose_base.segments() {
                    if let PathSegment::Field(k) | PathSegment::MapKey(k) = seg {
                        cur = cur.as_map()?.get_value(k)?;
                    }
                }
                Some(cur.as_map().is_some())
            })
            .unwrap_or(false);

        if existing_is_map {
            let mut ops = Vec::new();
            if let Some(c) = clip {
                ops.push(CharacterBatchOp::Write {
                    path: pose_base.child_field("clip"),
                    schema: char_string_prop_schema("clip", "Clip"),
                    write: LeafWrite::SetLiteral(PropertyLiteral::String(c)),
                });
            } else {
                ops.push(CharacterBatchOp::RevertIfPresent {
                    path: pose_base.child_field("clip"),
                    schema: char_string_prop_schema("clip", "Clip"),
                });
            }
            if let Some(m) = motion {
                ops.push(CharacterBatchOp::Write {
                    path: pose_base.child_field("motion"),
                    schema: char_string_prop_schema("motion", "Motion"),
                    write: LeafWrite::SetLiteral(PropertyLiteral::String(m)),
                });
            } else {
                ops.push(CharacterBatchOp::RevertIfPresent {
                    path: pose_base.child_field("motion"),
                    schema: char_string_prop_schema("motion", "Motion"),
                });
            }
            self.commit_batch_ops(
                project,
                preview,
                &ops,
                format!("Saved video pose `{name}`"),
            )?;
        } else {
            let (rel, src, generation) = self.ensure_loaded_working_copy(project)?;
            let mut fields = Vec::new();
            if let Some(c) = clip {
                fields.push(format!("clip: {:?}", c));
            }
            if let Some(m) = motion {
                fields.push(format!("motion: {:?}", m));
            }
            let raw = if fields.is_empty() {
                ".{}".to_string()
            } else {
                format!(".{{ {} }}", fields.join(", "))
            };
            let map_keys: Vec<&str> = if poses_path.len() == 2 {
                vec!["video", "poses"]
            } else {
                vec!["poses"]
            };
            let next = upsert_raw_hson_map_entry(&src, generation, &map_keys, &name, false, &raw)?;
            project.apply_hson_edit(&rel, None, next)?;
            self.refresh_after_session_mutation(
                project,
                preview,
                true,
                Some(format!("Saved video pose `{name}`")),
            );
        }

        self.video_pose_name.clear();
        self.video_pose_clip.clear();
        self.video_pose_motion.clear();
        self.pending_seed_video_pose = true;
        self.controls_dirty = true;
        Ok(name)
    }

    pub fn commit_delete_video_pose(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        pose_name: &str,
    ) -> Result<bool, String> {
        self.commit_delete_slotted_pose(project, preview, ActorKind::Video, pose_name)
    }

    fn commit_delete_slotted_pose(
        &mut self,
        project: &mut EditorProject,
        preview: Option<&mut CharacterPreviewState>,
        kind: ActorKind,
        pose_name: &str,
    ) -> Result<bool, String> {
        let (_, source, _) = self.ensure_loaded_working_copy(project)?;
        let mut ops = Vec::new();
        if let Some(basis_seq) = hson::parse_spanned(&source)
            .ok()
            .and_then(|sp| sp.root.as_map()?.get_value("basis")?.as_seq().cloned())
        {
            for (idx, el) in basis_seq.elements.iter().enumerate().rev() {
                if el.value.as_str() == Some(pose_name) {
                    ops.push(CharacterBatchOp::Write {
                        path: PropertyPath::field("basis"),
                        schema: char_string_list_schema("basis", "Basis"),
                        write: LeafWrite::RemoveListItem {
                            index: idx,
                            expected_item_id: None,
                        },
                    });
                }
            }
        }
        for def_key in ["defaultExpression", "default_expression"] {
            let p = PropertyPath::field(def_key);
            if self
                .doc
                .as_ref()
                .is_some_and(|d| d.default_expression.as_deref() == Some(pose_name))
                && is_character_hson_path_present(&source, &p)
            {
                ops.push(CharacterBatchOp::RevertIfPresent {
                    path: p,
                    schema: char_string_prop_schema(def_key, "Default Expression"),
                });
            }
        }
        let poses_path = resolve_poses_map_path(&source, kind);
        ops.push(CharacterBatchOp::Write {
            path: poses_path,
            schema: PropertySchema::new(
                "poses",
                ValueDomain::Map {
                    key_subtype: PropertySubType::None,
                    value: Box::new(PropertySchema::new(
                        "pose",
                        ValueDomain::Struct(StructSchemaRef::from("CharacterPoseDefinition")),
                    )),
                },
            ),
            write: LeafWrite::RemoveMapEntry {
                key: pose_name.to_owned(),
            },
        });
        self.commit_batch_ops(
            project,
            preview,
            &ops,
            format!("Removed {} pose `{pose_name}`", kind.label()),
        )
    }
}
