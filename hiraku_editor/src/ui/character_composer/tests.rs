//! Regression test suite for Wave 2B Slice 3: Live Character Composer Panel Migration onto
//! Lossless `PropertySession` + `HsonSourceBackend`, `EditorProject` Working-Copy Undo
//! Transactions, `CharacterPreviewSink`, `PetalsScalarInput` Dual Soft/Hard Bounds, and
//! `PetalsColorSwatch` + `ColorPanelPopover` (Astra Architecture Review §7.5, §7.7, §8, §12, §13).

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use bevy::{
    input_focus::{FocusCause, InputFocus},
    prelude::*,
    ui_widgets::{Activate, Button},
    window::RequestRedraw,
};
use hiraku_engine::authoring::AuthoringPreviewCatalog;
use hiraku_petals::{
    ColorPanelCancelled, ColorPanelChange, ColorPanelPopover, PetalsColorSwatchState,
    PetalsScalarParts, ScalarDragState, ScalarEditCancelled, ScalarEditMode, ScalarInputConfig,
    ScalarPrefixAccent, ScalarValueChange,
};

use crate::model::{
    EditorProject,
    character_doc::{ActorKind, CharacterDocument},
    project::{LogLevel, MAX_DOCUMENT_UNDO_ENTRIES},
    universal_inspector::{ChannelMask, PreviewPayload},
};
use crate::ui::character_preview::CharacterPreviewState;
use crate::ui::widgets::EditorWidgetsPlugin;

use super::{
    CharComposerTab, CharRightMode, CharacterComposerState, ComposerColorRole,
    ComposerOverrideRole, ComposerScalarRole, PartMaskEditorMode, PartSourceMode,
    char_composer_panel_scene, char_new_bar_scene,
    controls::{
        MountedComposerColorSwatch, MountedComposerScalar, build_scalar_props_for_role,
    },
    register_character_composer,
};

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempCharacterWorkspace {
    workspace_dir: PathBuf,
    assets_dir: PathBuf,
}

impl TempCharacterWorkspace {
    fn new(prefix: &str, char_rel: &str, char_hson_source: &str) -> Self {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let workspace_dir = std::env::temp_dir().join(format!(
            "hiraku_w2b_char_composer_{prefix}_{}_{seq}",
            std::process::id()
        ));
        let assets_dir = workspace_dir.join("project");
        let _ = fs::remove_dir_all(&workspace_dir);
        fs::create_dir_all(&assets_dir).expect("create temp project dir");

        fs::write(
            assets_dir.join("settings.hson"),
            ".{\n    name: \"Composer Test\",\n    canvasSize: (1920, 1080),\n    startup: \"main.hks\",\n}\n",
        )
        .expect("write settings.hson");
        fs::write(assets_dir.join("main.hks"), "say(\"hello\")\n").expect("write main.hks");

        let tex_dir = assets_dir.join("textures").join("alice");
        fs::create_dir_all(&tex_dir).expect("create texture dir");
        for png_name in ["body.png", "smile.png", "blink.png", "hat.png"] {
            image::RgbaImage::from_pixel(8, 8, image::Rgba([255, 255, 255, 255]))
                .save(tex_dir.join(png_name))
                .expect("write test png");
        }

        let char_path = assets_dir.join(char_rel);
        if let Some(parent) = char_path.parent() {
            fs::create_dir_all(parent).expect("create char parent dir");
        }
        fs::write(&char_path, char_hson_source).expect("write initial .char.hson");

        Self {
            workspace_dir,
            assets_dir,
        }
    }

    fn char_disk_path(&self, char_rel: &str) -> PathBuf {
        self.assets_dir.join(char_rel)
    }
}

impl Drop for TempCharacterWorkspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.workspace_dir);
    }
}

fn select_part(composer: &mut CharacterComposerState, part_id: &str) {
    let part = composer
        .doc
        .as_ref()
        .and_then(|d| d.parts.get(part_id))
        .cloned()
        .unwrap_or_else(|| panic!("missing part `{part_id}` in CharacterDocument"));
    composer.load_part_into_form(part_id, &part);
}

const CRLF_COMMENTED_ALICE_HSON: &str = concat!(
    "// 立绘立姿注释 — Author header comment that MUST survive every Composer edit!\r\n",
    ".{\r\n",
    "    name: \"alice\", // display label comment\r\n",
    "    /* block trivia before fade */ defaultFadeMs: 180,\r\n",
    "    customStudioMeta: .{\r\n",
    "        rigVersion: 3,\r\n",
    "        artist: \"Rin\",\r\n",
    "    },\r\n",
    "    slots: [\"base\", \"face\"],\r\n",
    "    basis: [\"default\"],\r\n",
    "    parts: .{\r\n",
    "        // Torso base layer comment\r\n",
    "        body: .{\r\n",
    "            path: \"textures/alice/body.png\",\r\n",
    "            slot: \"base\",\r\n",
    "            offset: (10, 20), // base torso offset\r\n",
    "            layer: 0,\r\n",
    "            blend: .normal,\r\n",
    "            customArtistPivotTag: \"chest_anchor\",\r\n",
    "        },\r\n",
    "        smile: .{\r\n",
    "            path: \"textures/alice/smile.png\",\r\n",
    "            slot: \"face\",\r\n",
    "            offset: (0, 64),\r\n",
    "            layer: 10,\r\n",
    "        },\r\n",
    "    },\r\n",
    "    expressions: .{\r\n",
    "        // Default standing expression\r\n",
    "        default: .{\r\n",
    "            parts: [\"body\", \"smile\"],\r\n",
    "        },\r\n",
    "    },\r\n",
    "}\r\n",
);

#[test]
fn composer_state_defaults_and_mode_toggles_roundtrip() {
    let state = CharacterComposerState::default();
    assert_eq!(state.right_mode, CharRightMode::Layers);
    assert_eq!(state.composer_tab, CharComposerTab::Parts);
    assert!(state.doc.is_none());
    assert!(state.pending_dialog.is_none());

    let source = state.part_source_mode;
    assert_eq!(source, PartSourceMode::Texture);
    assert_eq!(source.toggle(), PartSourceMode::Path);
    assert_eq!(source.toggle().toggle(), source);

    let mask = state.part_mask_mode;
    assert_eq!(mask, PartMaskEditorMode::Off);
    assert_eq!(mask.next(), PartMaskEditorMode::Write);
    assert_eq!(mask.next().next(), PartMaskEditorMode::Read);
    assert_eq!(mask.next().next().next(), mask);
}

#[test]
fn lossless_metadata_part_transforms_and_rgba_color_preserve_comments_crlf_and_custom_fields() {
    let char_rel = "characters/alice.char.hson";
    let ws = TempCharacterWorkspace::new("lossless", char_rel, CRLF_COMMENTED_ALICE_HSON);
    let mut project = EditorProject::load_directory(&ws.workspace_dir);
    let mut composer = CharacterComposerState::default();
    composer.load_for_character(&project, "alice");
    assert_eq!(composer.loaded_char_rel.as_deref(), Some(char_rel));

    // 1. Edit character root metadata (`name`, `scale`, `offset.x`, camelCase `defaultFadeMs`).
    assert!(
        composer
            .edit_character_name(&mut project, None, "Alice Liddell")
            .expect("edit_character_name")
    );
    assert!(
        composer
            .edit_character_scale(&mut project, None, 1.25, true)
            .expect("edit_character_scale")
    );
    assert!(
        composer
            .edit_character_offset_axis(&mut project, None, 0, -16.0, true)
            .expect("edit_character_offset_axis")
    );
    assert!(
        composer
            .edit_default_fade_ms(&mut project, None, 260, true)
            .expect("edit_default_fade_ms")
    );

    // 2. Select `body` part and edit `offset.x` (preserving untouched `20` Y channel & tuple `(...)`),
    //    `scale`, `pivot.y`, and 4-channel RGBA tint `color` (`Byte255`).
    select_part(&mut composer, "body");
    assert!(
        composer
            .edit_part_offset_axis(&mut project, None, 0, 48.0, true)
            .expect("edit_part_offset_axis")
    );
    assert!(
        composer
            .edit_part_scale(&mut project, None, 1.5, true)
            .expect("edit_part_scale")
    );
    assert!(
        composer
            .edit_part_pivot_axis(&mut project, None, 1, 72.0, true)
            .expect("edit_part_pivot_axis")
    );
    assert!(!composer.is_role_overridden(&project, ComposerOverrideRole::PartColor));
    assert!(
        composer
            .edit_part_color_rgba(
                &mut project,
                None,
                [240, 128, 64, 200],
                ChannelMask::RGBA,
                true,
            )
            .expect("edit_part_color_rgba")
    );
    assert!(composer.is_role_overridden(&project, ComposerOverrideRole::PartColor));

    let working = project
        .hson_document(char_rel)
        .expect("working copy in hson_documents")
        .source
        .clone();

    // Every `//` & `/* */` comment (including CJK), CRLF line endings, tuple syntax, camelCase
    // alias `defaultFadeMs`, and unknown custom extension fields MUST survive verbatim!
    assert!(working.contains("// 立绘立姿注释 — Author header comment that MUST survive every Composer edit!\r\n"));
    assert!(working.contains("// display label comment\r\n"));
    assert!(working.contains("/* block trivia before fade */ defaultFadeMs: 260,"));
    assert!(
        !working.contains("default_fade_ms"),
        "must patch existing camelCase `defaultFadeMs` in-place without inserting duplicate `default_fade_ms`: {working}"
    );
    assert!(working.contains("customStudioMeta: .{\r\n        rigVersion: 3,\r\n        artist: \"Rin\",\r\n    },"));
    assert!(working.contains("// Torso base layer comment\r\n"));
    assert!(working.contains("offset: (48.0, 20), // base torso offset\r\n"));
    assert!(working.contains("customArtistPivotTag: \"chest_anchor\",\r\n"));
    assert!(working.contains("// Default standing expression\r\n"));
    assert!(
        !working.replace("\r\n", "").contains('\n'),
        "CRLF document must not introduce bare LF line endings:\n{working}"
    );

    // Both `CharacterDocument::parse` and engine `AuthoringPreviewCatalog::load_with_overlay` parse cleanly.
    let parsed_doc = CharacterDocument::parse(&working).expect("CharacterDocument::parse");
    assert_eq!(parsed_doc.name, "Alice Liddell");
    assert!((parsed_doc.scale - 1.25).abs() < 1e-4);
    assert_eq!(parsed_doc.offset, [-16.0, 0.0]);
    assert_eq!(parsed_doc.default_fade_ms, Some(260));
    let body_def = parsed_doc.parts.get("body").expect("parsed body part");
    assert_eq!(body_def.offset, [48.0, 20.0]);
    assert!((body_def.scale - 1.5).abs() < 1e-4);
    assert_eq!(body_def.pivot, [0.0, 72.0]);
    assert_eq!(body_def.color, [240, 128, 64, 200]);

    let engine_cat = AuthoringPreviewCatalog::load_with_overlay(&project.root, &project.psd_overlay)
        .expect("engine AuthoringPreviewCatalog::load_with_overlay");
    let spec = engine_cat
        .compose_character("Alice Liddell", &["default".to_string()])
        .expect("engine compose_character");
    assert_eq!(spec.character_id, "Alice Liddell");
    let engine_body = spec
        .layers
        .iter()
        .find(|l| l.part_id == "body")
        .expect("engine body layer");
    assert_eq!(engine_body.offset, [48.0, 20.0]);
    assert_eq!(engine_body.color, [240, 128, 64, 200]);

    // 3. Reverting the explicit `PartColor` override removes `color` cleanly without disturbing
    //    neighbouring fields or `customArtistPivotTag`.
    assert!(
        composer
            .revert_override_role(&mut project, None, ComposerOverrideRole::PartColor)
            .expect("revert PartColor override")
    );
    assert!(!composer.is_role_overridden(&project, ComposerOverrideRole::PartColor));
    assert_eq!(composer.part_color_rgba, [255, 255, 255, 255]);
    let after_revert = &project.hson_document(char_rel).unwrap().source;
    assert!(after_revert.contains("customArtistPivotTag: \"chest_anchor\",\r\n"));
    let reverted_doc = CharacterDocument::parse(after_revert).expect("parse after revert");
    assert_eq!(reverted_doc.parts["body"].color, [255, 255, 255, 255]);
}

#[test]
fn scrub_coalesces_to_single_undo_step_and_cancel_at_full_80_capacity_evicts_zero_entries() {
    let char_rel = "characters/alice.char.hson";
    let ws = TempCharacterWorkspace::new("scrub_undo", char_rel, CRLF_COMMENTED_ALICE_HSON);
    let mut project = EditorProject::load_directory(&ws.workspace_dir);
    let mut preview = CharacterPreviewState::default();
    preview.selected_character = Some("alice".into());
    let mut composer = CharacterComposerState::default();
    composer.load_for_character(&project, "alice");
    select_part(&mut composer, "body");

    // 1. Run 60 intermediate 60Hz color scrub frames (`committed: false`) + 1 release (`committed: true`).
    //    Note: `body.color` starts absent in baseline `.char.hson`; partial RGB scrub (as from an HSV
    //    wheel drag) must materialize full `[r, g, b, 255]` without zeroing alpha!
    composer.preview_sink.lock().unwrap().messages.clear();
    for frame in 1..=60u8 {
        composer
            .edit_part_color_rgba(
                &mut project,
                Some(&mut preview),
                [255 - frame, 100 + frame, 80, 255],
                ChannelMask::RGB,
                false,
            )
            .expect("60Hz color scrub frame");
    }
    assert_eq!(
        project
            .hson_document(char_rel)
            .map_or(0, |d| d.undo_stack.len()),
        0,
        "uncommitted scrub frames must push 0 Undo entries"
    );
    let scrub_msgs = composer.preview_sink.lock().unwrap().messages.clone();
    assert!(
        scrub_msgs.iter().any(|m| matches!(
            &m.kind,
            PreviewPayload::Apply { address, .. } if address.document.as_str() == char_rel
        )),
        "CharacterPreviewSink must receive live PreviewPayload::Apply messages during scrub"
    );

    composer
        .edit_part_color_rgba(
            &mut project,
            Some(&mut preview),
            [180, 170, 90, 255],
            ChannelMask::RGB,
            true,
        )
        .expect("commit color scrub on pointer release");

    let hdoc = project.hson_document(char_rel).expect("hdoc after commit");
    assert_eq!(
        hdoc.undo_stack.len(),
        1,
        "60 scrub frames + 1 release commit must coalesce into exactly 1 Cmd+Z Undo entry"
    );
    assert_eq!(
        composer.doc.as_ref().unwrap().parts["body"].color,
        [180, 170, 90, 255],
        "absent optional color materialized via RGB wheel scrub must preserve default alpha 255"
    );

    // 2. Single `Cmd+Z` Undo restores exact pre-scrub `.char.hson` source (and `Cmd+Shift+Z` Redo re-applies).
    let committed_source = hdoc.source.clone();
    assert!(project.undo_hson(char_rel), "Cmd+Z undo");
    composer.sync_from_project_working_copy(&project, Some(&mut preview));
    assert_eq!(
        project.hson_document(char_rel).unwrap().source,
        CRLF_COMMENTED_ALICE_HSON
    );
    assert_eq!(
        composer.doc.as_ref().unwrap().parts["body"].color,
        [255, 255, 255, 255]
    );

    assert!(project.redo_hson(char_rel), "Cmd+Shift+Z redo");
    composer.sync_from_project_working_copy(&project, Some(&mut preview));
    assert_eq!(
        project.hson_document(char_rel).unwrap().source,
        committed_source
    );
    assert_eq!(
        composer.doc.as_ref().unwrap().parts["body"].color,
        [180, 170, 90, 255]
    );

    // 3. Fill Undo stack to `MAX_DOCUMENT_UNDO_ENTRIES` (80), then perform multi-frame scrubs + Cancel
    //    and verify ZERO oldest Undo entries are evicted!
    let current_undo_len = project.hson_document(char_rel).unwrap().undo_stack.len();
    for step in current_undo_len..MAX_DOCUMENT_UNDO_ENTRIES {
        composer
            .edit_part_offset_axis(&mut project, None, 0, 10.0 + step as f64, true)
            .expect("fill undo stack");
    }
    let hdoc_full = project.hson_document(char_rel).unwrap();
    assert_eq!(hdoc_full.undo_stack.len(), MAX_DOCUMENT_UNDO_ENTRIES);
    let oldest_snapshot = hdoc_full.undo_stack[0].clone();
    let pre_cancel_source = hdoc_full.source.clone();

    composer.preview_sink.lock().unwrap().messages.clear();
    for step in 1..=25 {
        composer
            .edit_part_offset_axis(
                &mut project,
                Some(&mut preview),
                1,
                200.0 + f64::from(step),
                false,
            )
            .expect("scrub offset y at full undo stack");
    }
    assert_ne!(
        project.hson_document(char_rel).unwrap().source,
        pre_cancel_source,
        "live working copy should reflect in-flight scrub"
    );

    composer.cancel_active_scrub(&mut project, Some(&mut preview));

    let hdoc_after_cancel = project.hson_document(char_rel).unwrap();
    assert_eq!(
        hdoc_after_cancel.undo_stack.len(),
        MAX_DOCUMENT_UNDO_ENTRIES,
        "scrub+cancel must keep all 80 Undo entries intact"
    );
    assert_eq!(
        hdoc_after_cancel.undo_stack[0],
        oldest_snapshot,
        "scrub+cancel at full 80-entry Undo capacity must evict 0 entries"
    );
    assert_eq!(
        hdoc_after_cancel.source, pre_cancel_source,
        "scrub+cancel must restore exact pre-scrub HSON source"
    );
    let cancel_msgs = composer.preview_sink.lock().unwrap().messages.clone();
    assert!(
        cancel_msgs
            .iter()
            .any(|m| matches!(m.kind, PreviewPayload::Cancel { .. })),
        "CharacterPreviewSink must receive PreviewPayload::Cancel on scrub cancellation"
    );
}

#[test]
fn commit_updates_in_memory_character_preview_immediately_and_flushes_to_disk_only_on_save() {
    let char_rel = "characters/alice.char.hson";
    let ws = TempCharacterWorkspace::new("commit_vs_save", char_rel, CRLF_COMMENTED_ALICE_HSON);
    let disk_path = ws.char_disk_path(char_rel);

    let mut project = EditorProject::load_directory(&ws.workspace_dir);
    let mut preview = CharacterPreviewState::default();
    preview.selected_character = Some("alice".into());
    let mut composer = CharacterComposerState::default();
    composer.load_for_character(&project, "alice");
    select_part(&mut composer, "body");

    // Commit part offset & RGBA tint color edits in memory.
    composer
        .edit_part_offset_axis(&mut project, Some(&mut preview), 0, 125.0, true)
        .expect("commit offset x");
    composer
        .edit_part_offset_axis(&mut project, Some(&mut preview), 1, -40.0, true)
        .expect("commit offset y");
    composer
        .edit_part_color_rgba(
            &mut project,
            Some(&mut preview),
            [210, 110, 75, 192],
            ChannelMask::RGBA,
            true,
        )
        .expect("commit RGBA color");

    // 1. In-memory character preview catalog (`AuthoringPreviewCatalog::load_with_overlay`) reflects
    //    the committed edits IMMEDIATELY via `project.psd_overlay`!
    let live_catalog = AuthoringPreviewCatalog::load_with_overlay(&project.root, &project.psd_overlay)
        .expect("AuthoringPreviewCatalog::load_with_overlay");
    let composed = live_catalog
        .compose_character("alice", &["default".to_string()])
        .expect("compose_character from live overlay");
    let body_layer = composed
        .layers
        .iter()
        .find(|layer| layer.part_id == "body")
        .expect("composed body layer");
    assert_eq!(body_layer.offset, [125.0, -40.0]);
    assert_eq!(body_layer.color, [210, 110, 75, 192]);

    // 2. Disk file MUST remain 100% untouched before explicit Save!
    let on_disk_before_save = fs::read_to_string(&disk_path).expect("read disk before save");
    assert_eq!(
        on_disk_before_save, CRLF_COMMENTED_ALICE_HSON,
        "Commit must ONLY update working copy + VFS overlay without overwriting disk before Save"
    );
    assert!(project.hson_document(char_rel).unwrap().dirty);

    // 3. Explicit Save (`save_character_to_disk`) flushes the lossless working copy verbatim to disk
    //    (without re-serializing via `CharacterDocument::to_hson()`).
    let expected_working_copy = project.hson_document(char_rel).unwrap().source.clone();
    let saved = composer
        .save_character_to_disk(&mut project)
        .expect("explicit save_character_to_disk");
    assert!(saved);
    assert!(!project.hson_document(char_rel).unwrap().dirty);

    let on_disk_after_save = fs::read_to_string(&disk_path).expect("read disk after save");
    assert_eq!(on_disk_after_save, expected_working_copy);
    assert!(on_disk_after_save.contains("// 立绘立姿注释"));
    assert!(on_disk_after_save.contains("customStudioMeta:"));
    assert!(on_disk_after_save.contains("customArtistPivotTag: \"chest_anchor\""));
    assert!(!on_disk_after_save.replace("\r\n", "").contains('\n'));

    // 4. Scaffolding a brand-new character uses `to_hson()` only for initial working-copy creation
    //    and likewise defers disk write until explicit Save.
    let new_rel = composer
        .scaffold_new_character(
            &mut project,
            Some(&mut preview),
            "bob".into(),
            ActorKind::Layered2d,
        )
        .expect("scaffold new character bob");
    let bob_disk = ws.char_disk_path(&new_rel);
    assert!(
        !bob_disk.exists(),
        "newly scaffolded character stays in working copy until explicit Save"
    );
    assert!(
        composer
            .save_character_to_disk(&mut project)
            .expect("save newly scaffolded bob")
    );
    assert!(bob_disk.exists());
    let bob_src = fs::read_to_string(&bob_disk).expect("read saved bob.char.hson");
    let bob_parsed = CharacterDocument::parse(&bob_src).expect("parse saved bob.char.hson");
    assert_eq!(bob_parsed.name, "bob");
}

#[test]
fn lossless_structural_part_and_expression_commits_preserve_comments_and_support_undo() {
    let char_rel = "characters/alice.char.hson";
    let ws = TempCharacterWorkspace::new("structural", char_rel, CRLF_COMMENTED_ALICE_HSON);
    let mut project = EditorProject::load_directory(&ws.workspace_dir);
    let mut composer = CharacterComposerState::default();
    composer.load_for_character(&project, "alice");

    // Add slot, add new part, duplicate part, create expression, toggle part membership, rename expr.
    assert!(
        composer
            .commit_add_slot(&mut project, None, "accessory")
            .expect("commit_add_slot")
    );
    composer.reset_part_form("hat".into());
    composer.part_id = "hat".into();
    composer.part_source_mode = PartSourceMode::Path;
    composer.part_texture = "textures/alice/hat.png".into();
    composer.part_slot = "accessory".into();
    composer.part_offset_val = [4.0, 140.0];
    composer.part_scale_val = 1.1;
    composer.part_color_rgba = [250, 220, 200, 255];
    assert_eq!(
        composer
            .commit_upsert_part_from_form(&mut project, None)
            .expect("upsert hat part"),
        "hat"
    );
    let dup_id = composer
        .commit_duplicate_part(&mut project, None, "hat")
        .expect("duplicate hat part");
    assert_eq!(dup_id, "hat_copy");

    assert!(
        composer
            .commit_add_expression(&mut project, None, "happy_hat")
            .expect("create expression")
    );
    assert!(
        composer
            .commit_toggle_expr_part(&mut project, None, "happy_hat", "hat")
            .expect("toggle hat in happy_hat")
    );
    composer.selected_expr = Some("happy_hat".into());
    composer.expr_rename_input = "cheerful_hat".into();
    assert_eq!(
        composer
            .commit_rename_selected_expression(&mut project, None)
            .expect("rename expression"),
        "cheerful_hat"
    );

    let working = project.hson_document(char_rel).unwrap().source.clone();
    assert!(working.contains("// 立绘立姿注释"));
    assert!(working.contains("customStudioMeta:"));
    assert!(working.contains("customArtistPivotTag: \"chest_anchor\""));
    let parsed = CharacterDocument::parse(&working).expect("parse after structural edits");
    assert!(parsed.parts.contains_key("hat"));
    assert!(parsed.parts.contains_key("hat_copy"));
    assert!(parsed.expressions.contains_key("cheerful_hat"));
    assert!(!parsed.expressions.contains_key("happy_hat"));

    // Undo step-by-step all 6 structural commits back to the original source!
    for _ in 0..6 {
        assert!(project.undo_hson(char_rel));
    }
    assert_eq!(
        project.hson_document(char_rel).unwrap().source,
        CRLF_COMMENTED_ALICE_HSON
    );
}

#[test]
fn mounted_petals_controls_enforce_bounds_open_color_popover_and_preserve_focus_without_despawn() {
    let char_rel = "characters/alice.char.hson";
    let ws = TempCharacterWorkspace::new("petals_ui", char_rel, CRLF_COMMENTED_ALICE_HSON);
    let project = EditorProject::load_directory(&ws.workspace_dir);

    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        AssetPlugin::default(),
        bevy::scene::ScenePlugin,
        hiraku_petals::PetalsPlugin,
        EditorWidgetsPlugin,
    ))
    .init_asset::<Font>()
    .init_resource::<ButtonInput<KeyCode>>()
    .add_message::<RequestRedraw>()
    .insert_resource(project)
    .init_resource::<CharacterPreviewState>()
    .init_resource::<InputFocus>();
    register_character_composer(&mut app);

    {
        let mut preview = app.world_mut().resource_mut::<CharacterPreviewState>();
        preview.selected_character = Some("alice".into());
    }
    {
        let mut composer = app.world_mut().resource_mut::<CharacterComposerState>();
        composer.right_mode = CharRightMode::Composer;
    }

    let root = app
        .world_mut()
        .spawn_scene(char_composer_panel_scene())
        .expect("spawn char_composer_panel_scene")
        .id();
    app.update();

    // Select `"body"` for editing and reconcile controls.
    {
        let mut composer = app.world_mut().resource_mut::<CharacterComposerState>();
        select_part(&mut composer, "body");
    }
    app.update();

    // 1. Locate mounted `PetalsScalarInput` controls and verify dual soft/hard bounds, `px` units, & axis accents.
    let find_scalar_root = |world: &mut World, target: ComposerScalarRole| -> Entity {
        world
            .query::<(&ComposerScalarRole, &PetalsScalarParts)>()
            .iter(world)
            .find_map(|(r, parts)| (*r == target).then_some(parts.root))
            .unwrap_or_else(|| panic!("missing mounted PetalsScalarInput for {target:?}"))
    };

    let part_scale_root = find_scalar_root(app.world_mut(), ComposerScalarRole::PartScale);
    let scale_cfg = app
        .world()
        .get::<ScalarInputConfig>(part_scale_root)
        .expect("PartScale ScalarInputConfig");
    assert_eq!(scale_cfg.soft_min, Some(0.1));
    assert_eq!(scale_cfg.soft_max, Some(3.0));
    assert_eq!(scale_cfg.hard_min, Some(0.0));
    assert_eq!(scale_cfg.hard_max, Some(16.0));

    let part_off_x_root = find_scalar_root(app.world_mut(), ComposerScalarRole::PartOffsetAxis(0));
    let part_off_y_root = find_scalar_root(app.world_mut(), ComposerScalarRole::PartOffsetAxis(1));
    let off_x_cfg = app
        .world()
        .get::<ScalarInputConfig>(part_off_x_root)
        .expect("PartOffsetAxis(0) ScalarInputConfig");
    let off_y_cfg = app
        .world()
        .get::<ScalarInputConfig>(part_off_y_root)
        .expect("PartOffsetAxis(1) ScalarInputConfig");
    assert_eq!(off_x_cfg.prefix_accent, Some(ScalarPrefixAccent::X.color()));
    assert_eq!(off_y_cfg.prefix_accent, Some(ScalarPrefixAccent::Y.color()));
    {
        let composer = app.world().resource::<CharacterComposerState>();
        let off_x_props =
            build_scalar_props_for_role(composer, &ComposerScalarRole::PartOffsetAxis(0));
        let off_y_props =
            build_scalar_props_for_role(composer, &ComposerScalarRole::PartOffsetAxis(1));
        assert_eq!(off_x_props.suffix.as_deref(), Some("px"));
        assert_eq!(off_y_props.suffix.as_deref(), Some("px"));
    }

    let alpha_root = find_scalar_root(app.world_mut(), ComposerScalarRole::PartColorChannel(3));
    let alpha_cfg = app
        .world()
        .get::<ScalarInputConfig>(alpha_root)
        .expect("PartColorChannel(3) ScalarInputConfig");
    assert!(alpha_cfg.is_integer);
    assert_eq!(alpha_cfg.hard_min, Some(0.0));
    assert_eq!(alpha_cfg.hard_max, Some(255.0));

    // 2. Focus `PartOffsetAxis(0)` inner text input and simulate live scrub + commit across updates;
    //    verify mounted `Entity` IDs and `InputFocus` are preserved (no `despawn_children()` focus loss!).
    let off_x_text = app
        .world()
        .get::<PetalsScalarParts>(part_off_x_root)
        .unwrap()
        .text_input;
    let slot_count_before = app
        .world_mut()
        .query::<&MountedComposerScalar>()
        .iter(app.world())
        .count();
    let swatch_root_before = app
        .world_mut()
        .query::<(&ComposerColorRole, Entity)>()
        .iter(app.world())
        .find_map(|(&role, ent)| (role == ComposerColorRole::PartTintColor).then_some(ent))
        .expect("mounted PartTintColor PetalsColorSwatch");
    assert!(
        app.world_mut()
            .query::<&MountedComposerColorSwatch>()
            .iter(app.world())
            .any(|m| m.swatch_root == swatch_root_before)
    );

    app.world_mut()
        .resource_mut::<InputFocus>()
        .set(off_x_text, FocusCause::Navigated);
    app.world_mut()
        .get_mut::<ScalarDragState>(part_off_x_root)
        .unwrap()
        .mode = ScalarEditMode::Editing;

    for v in [32.0, 48.0, 64.0] {
        app.world_mut().trigger(ScalarValueChange {
            entity: part_off_x_root,
            value: v,
            formatted: format!("{v:.0}"),
            committed: false,
        });
        app.update();
        assert_eq!(
            app.world().resource::<InputFocus>().get(),
            Some(off_x_text),
            "active InputFocus must never be lost during live scalar scrub updates"
        );
    }
    app.world_mut()
        .get_mut::<ScalarDragState>(part_off_x_root)
        .unwrap()
        .mode = ScalarEditMode::Idle;
    app.world_mut().trigger(ScalarValueChange {
        entity: part_off_x_root,
        value: 64.0,
        formatted: "64".into(),
        committed: true,
    });
    app.update();

    assert_eq!(
        find_scalar_root(app.world_mut(), ComposerScalarRole::PartOffsetAxis(0)),
        part_off_x_root,
        "PetalsScalarInput entity must be reconciled in-place without despawning"
    );
    assert_eq!(
        app.world_mut()
            .query::<&MountedComposerScalar>()
            .iter(app.world())
            .count(),
        slot_count_before
    );
    assert_eq!(
        app.world().resource::<InputFocus>().get(),
        Some(off_x_text),
        "InputFocus must remain intact after scalar commit"
    );

    // 3. Activate `PartTintColor` swatch -> opens `ColorPanelPopover` -> live scrub + cancel + commit!
    app.world_mut().trigger(Activate {
        entity: swatch_root_before,
    });
    app.update();

    let color_panel_ent = app
        .world_mut()
        .query::<&ColorPanelPopover>()
        .iter(app.world())
        .find_map(|pop| (pop.overlay.anchor == swatch_root_before).then_some(pop.color_panel))
        .expect("anchored ColorPanelPopover spawned for PartTintColor swatch");

    // Scrub then cancel -> 0 Undo entries pushed, color restored to [255, 255, 255, 255].
    let undo_before_color = app
        .world()
        .resource::<EditorProject>()
        .hson_document(char_rel)
        .unwrap()
        .undo_stack
        .len();
    app.world_mut().trigger(ColorPanelChange {
        entity: color_panel_ent,
        rgba: [0.2, 0.4, 0.8, 0.5],
        changed_mask: 0b1111,
        committed: false,
    });
    app.update();
    app.world_mut().trigger(ColorPanelCancelled {
        entity: color_panel_ent,
        restored_rgba: [1.0, 1.0, 1.0, 1.0],
    });
    app.update();
    assert_eq!(
        app.world()
            .resource::<EditorProject>()
            .hson_document(char_rel)
            .unwrap()
            .undo_stack
            .len(),
        undo_before_color
    );

    // Now scrub + release commit on `ColorPanelPopover` -> pushes 1 Undo step & syncs swatch state!
    app.world_mut().trigger(ColorPanelChange {
        entity: color_panel_ent,
        rgba: [200.0 / 255.0, 100.0 / 255.0, 50.0 / 255.0, 180.0 / 255.0],
        changed_mask: 0b1111,
        committed: false,
    });
    app.update();
    app.world_mut().trigger(ColorPanelChange {
        entity: color_panel_ent,
        rgba: [200.0 / 255.0, 100.0 / 255.0, 50.0 / 255.0, 180.0 / 255.0],
        changed_mask: 0b1111,
        committed: true,
    });
    app.update();

    let proj = app.world().resource::<EditorProject>();
    let hdoc = proj.hson_document(char_rel).unwrap();
    assert_eq!(hdoc.undo_stack.len(), undo_before_color + 1);
    assert!(hdoc.source.contains("// 立绘立姿注释"));
    assert!(hdoc.source.contains("offset: (64.0, 20), // base torso offset\r\n"));
    let parsed = CharacterDocument::parse(&hdoc.source).unwrap();
    assert_eq!(parsed.parts["body"].color, [200, 100, 50, 180]);

    let swatch_state = app
        .world()
        .get::<PetalsColorSwatchState>(swatch_root_before)
        .expect("synced PetalsColorSwatchState");
    assert!((swatch_state.rgba[0] - 200.0 / 255.0).abs() < 0.01);
    assert!((swatch_state.rgba[3] - 180.0 / 255.0).abs() < 0.01);
    assert!(app.world().get_entity(root).is_ok());
}

#[test]
fn lossless_gltf_camera_toon_float01_colors_and_morph_weights_preserve_comments_and_materials() {
    let char_rel = "characters/shinano.char.hson";
    let gltf_hson = concat!(
        "// 3D glTF character rig with custom per-material Toon overrides\r\n",
        ".{\r\n",
        "    name: \"shinano\",\r\n",
        "    kind: .gltf,\r\n",
        "    gltf: .{\r\n",
        "        model: \"models/shinano.glb\",\r\n",
        "        camera: .{\r\n",
        "            distance: 2.2,\r\n",
        "            fovDeg: 35, // keep camelCase fovDeg\r\n",
        "            lookAt: [0, 1.0, 0],\r\n",
        "        },\r\n",
        "        shading: .{\r\n",
        "            kind: \"toon\",\r\n",
        "            shadeColor: [0.80, 0.72, 0.76],\r\n",
        "            outlineWidth: 1.2,\r\n",
        "            materials: .{\r\n",
        "                // Artist face normal override — must never be clobbered!\r\n",
        "                Shinano_face: .{\r\n",
        "                    isFace: true,\r\n",
        "                    faceNormalBlend: 0.85,\r\n",
        "                },\r\n",
        "            },\r\n",
        "        },\r\n",
        "        poses: .{\r\n",
        "            smile: .{\r\n",
        "                morphs: .{\r\n",
        "                    expr_smile: 0.4,\r\n",
        "                },\r\n",
        "            },\r\n",
        "        },\r\n",
        "    },\r\n",
        "}\r\n",
    );
    let ws = TempCharacterWorkspace::new("gltf_toon", char_rel, gltf_hson);
    let mut project = EditorProject::load_directory(&ws.workspace_dir);
    let mut composer = CharacterComposerState::default();
    composer.load_for_character(&project, "shinano");

    // Edit camelCase `fovDeg`, Toon `Float01` `shadeColor` + `outlineColor`, and morph pose weight.
    assert!(
        composer
            .edit_gltf_camera_fov(&mut project, None, 28.5, true)
            .expect("edit_gltf_camera_fov")
    );
    composer
        .edit_gltf_toon_rgb_color(
            &mut project,
            None,
            "shadeColor",
            [0.65, 0.58, 0.70],
            ChannelMask::RGB,
            false,
        )
        .expect("scrub Toon shadeColor");
    assert!(
        composer
            .edit_gltf_toon_rgb_color(
                &mut project,
                None,
                "shadeColor",
                [0.62, 0.55, 0.68],
                ChannelMask::RGB,
                true,
            )
            .expect("commit Toon shadeColor")
    );
    assert!(
        composer
            .edit_gltf_morph_weight(&mut project, None, "smile", "expr_smile", 0.92, true)
            .expect("edit_gltf_morph_weight")
    );

    let hdoc = project.hson_document(char_rel).expect("shinano hdoc");
    assert_eq!(
        hdoc.undo_stack.len(),
        3,
        "FOV commit + coalesced Toon color scrub/commit + morph weight commit = 3 Undo entries"
    );
    assert!(hdoc.source.contains("// 3D glTF character rig with custom per-material Toon overrides\r\n"));
    assert!(hdoc.source.contains("// keep camelCase fovDeg\r\n"));
    assert!(!hdoc.source.contains("fov_deg"));
    assert!(hdoc.source.contains("// Artist face normal override — must never be clobbered!\r\n"));
    assert!(hdoc.source.contains("Shinano_face: .{\r\n                    isFace: true,"));
    assert!(!hdoc.source.replace("\r\n", "").contains('\n'));

    let parsed = CharacterDocument::parse(&hdoc.source).expect("parse edited 3D glTF doc");
    assert!((parsed.gltf.camera.fov_deg - 28.5).abs() < 1e-4);
    assert!((parsed.gltf.poses["smile"].morphs["expr_smile"] - 0.92).abs() < 1e-4);
    let hiraku_engine::toon::GltfShadingConfig::Toon(toon) = &parsed.gltf.shading else {
        panic!("expected Toon shading");
    };
    assert!((toon.shade_color[0] - 0.62).abs() < 1e-4);
    assert_eq!(toon.materials["Shinano_face"].is_face, Some(true));
}

#[test]
fn p0_01_create_character_collision_rejects_case_and_slug_duplicates_preserving_working_copy_overlay_and_disk()
{
    let hero_rel = "characters/hero.char.hson";
    let hero_disk_hson = CRLF_COMMENTED_ALICE_HSON.replace("name: \"alice\"", "name: \"hero\"");
    let ws = TempCharacterWorkspace::new("p0_01_collision", hero_rel, &hero_disk_hson);
    let hero_disk_path = ws.char_disk_path(hero_rel);

    // Also place a disk-only `villain.char.hson` (never loaded into `hson_documents`) and a
    // virtual-overlay-only `phantom.char.hson` (only in `psd_overlay.files`).
    let villain_disk_path = ws.char_disk_path("characters/villain.char.hson");
    let villain_disk_hson = "// Villain comment\r\n.{ name: \"villain\", slots: [\"base\"] }\r\n";
    fs::write(&villain_disk_path, villain_disk_hson).expect("write villain.char.hson");

    let mut project = EditorProject::load_directory(&ws.workspace_dir);
    let phantom_overlay_bytes =
        b"// Overlay phantom\n.{ name: \"phantom_actor\", slots: [\"base\"] }\n".to_vec();
    project
        .psd_overlay
        .files
        .insert("characters/phantom.char.hson".to_string(), phantom_overlay_bytes.clone());

    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        AssetPlugin::default(),
        bevy::scene::ScenePlugin,
        hiraku_petals::PetalsPlugin,
        EditorWidgetsPlugin,
    ))
    .init_asset::<Font>()
    .init_resource::<ButtonInput<KeyCode>>()
    .add_message::<RequestRedraw>()
    .insert_resource(project)
    .init_resource::<CharacterPreviewState>()
    .init_resource::<InputFocus>();
    register_character_composer(&mut app);

    {
        let mut preview = app.world_mut().resource_mut::<CharacterPreviewState>();
        preview.selected_character = Some("hero".into());
    }
    {
        let mut composer = app.world_mut().resource_mut::<CharacterComposerState>();
        composer.right_mode = CharRightMode::Composer;
    }

    let new_bar_root = app
        .world_mut()
        .spawn_scene(char_new_bar_scene())
        .expect("spawn char_new_bar_scene")
        .id();
    let _panel_root = app
        .world_mut()
        .spawn_scene(char_composer_panel_scene())
        .expect("spawn char_composer_panel_scene")
        .id();
    app.update();

    // Apply unsaved lossless edits to `hero.char.hson` so working copy differs from disk and has Undo history.
    app.world_mut().resource_scope(|world, mut composer: Mut<CharacterComposerState>| {
        select_part(&mut composer, "body");
        world.resource_scope(|world, mut project: Mut<EditorProject>| {
            let mut preview = world.resource_mut::<CharacterPreviewState>();
            composer
                .edit_part_offset_axis(&mut project, Some(&mut preview), 0, 96.0, true)
                .expect("edit hero part offset");
            composer
                .edit_part_color_rgba(
                    &mut project,
                    Some(&mut preview),
                    [230, 140, 80, 220],
                    ChannelMask::RGBA,
                    true,
                )
                .expect("edit hero part color");
        });
    });
    app.update();

    let (expected_working, expected_undo, expected_overlay) = {
        let proj = app.world().resource::<EditorProject>();
        let hdoc = proj.hson_document(hero_rel).expect("dirty hero working copy");
        assert!(hdoc.dirty);
        assert_eq!(hdoc.undo_stack.len(), 2);
        let ov = proj
            .psd_overlay
            .files
            .get(hero_rel)
            .cloned()
            .expect("hero in psd_overlay");
        (hdoc.source.clone(), hdoc.undo_stack.clone(), ov)
    };

    // Locate the mounted `Create` `@PetalsButton` inside `char_new_bar_scene()`.
    let create_btn = {
        let w = app.world();
        let mut stack = vec![new_bar_root];
        let mut found = None;
        while let Some(ent) = stack.pop() {
            if w.get::<Button>(ent).is_some() {
                found = Some(ent);
                break;
            }
            if let Some(children) = w.get::<Children>(ent) {
                stack.extend(children.iter());
            }
        }
        found.expect("mounted Create PetalsButton in char_new_bar_scene")
    };

    // Attempt colliding creations via BOTH the mounted `Create` button (`"Hero"`, `"HERO"`) and
    // direct `scaffold_new_character` (`"hero"`, `"Hero!"`, `"Villain"`, `"Phantom"`, `"phantom_actor"`).
    for ui_collision in ["Hero", "hero", "HERO", "Hero!"] {
        {
            let mut composer = app.world_mut().resource_mut::<CharacterComposerState>();
            composer.new_char_open = true;
            composer.new_char_name = ui_collision.to_string();
        }
        let err_logs_before = app
            .world()
            .resource::<EditorProject>()
            .logs
            .iter()
            .filter(|l| l.level == LogLevel::Error)
            .count();
        app.world_mut().trigger(Activate { entity: create_btn });
        app.update();

        let proj = app.world().resource::<EditorProject>();
        let err_logs_after = proj
            .logs
            .iter()
            .filter(|l| l.level == LogLevel::Error)
            .count();
        assert_eq!(
            err_logs_after,
            err_logs_before + 1,
            "clicking Create with colliding `{ui_collision}` must log an error"
        );
        let hdoc = proj.hson_document(hero_rel).unwrap();
        assert_eq!(
            hdoc.source, expected_working,
            "colliding `{ui_collision}` must leave unsaved working copy byte-for-byte untouched"
        );
        assert!(hdoc.dirty);
        assert_eq!(hdoc.undo_stack, expected_undo);
        assert_eq!(proj.psd_overlay.files.get(hero_rel), Some(&expected_overlay));
        assert_eq!(
            fs::read_to_string(&hero_disk_path).unwrap(),
            hero_disk_hson,
            "colliding `{ui_collision}` must leave on-disk hero.char.hson byte-for-byte untouched"
        );
        assert_eq!(
            app.world()
                .resource::<CharacterComposerState>()
                .loaded_char_id
                .as_deref(),
            Some("hero")
        );
    }

    // Verify collisions against disk-only `villain.char.hson` and overlay-only `phantom.char.hson`.
    app.world_mut().resource_scope(|world, mut composer: Mut<CharacterComposerState>| {
        let mut proj = world.resource_mut::<EditorProject>();
        for bad in ["Villain", "villain", "Phantom", "phantom_actor", "   ", "!!!"] {
            assert!(
                composer
                    .scaffold_new_character(&mut proj, None, bad.to_string(), ActorKind::Layered2d)
                    .is_err(),
                "expected collision/validation rejection for `{bad}`"
            );
        }
        assert!(proj.hson_document("characters/villain.char.hson").is_none());
        assert_eq!(
            fs::read_to_string(&villain_disk_path).unwrap(),
            villain_disk_hson
        );
        assert_eq!(
            proj.psd_overlay.files.get("characters/phantom.char.hson"),
            Some(&phantom_overlay_bytes)
        );
    });

    // Atomic save of `hero.char.hson` flushes the preserved working copy cleanly with 0 temp files left behind.
    app.world_mut().resource_scope(|world, mut composer: Mut<CharacterComposerState>| {
        let mut proj = world.resource_mut::<EditorProject>();
        assert!(composer.save_character_to_disk(&mut proj).expect("atomic save"));
    });
    assert_eq!(fs::read_to_string(&hero_disk_path).unwrap(), expected_working);
    let leftover_tmps: Vec<_> = fs::read_dir(hero_disk_path.parent().unwrap())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(".hiraku_char_tmp_"))
        .collect();
    assert!(
        leftover_tmps.is_empty(),
        "atomic save must leave zero temporary files behind: {leftover_tmps:?}"
    );
}

#[test]
fn p1_07_toon_shorthand_promotion_stays_inside_undo_and_cancel_transaction_in_session_and_mounted_ui()
{
    let char_rel = "characters/shinano_short.char.hson";
    let shorthand_hson = concat!(
        "// 3D glTF rig using shorthand \"toon\" shading\r\n",
        ".{\r\n",
        "    name: \"shinano_short\",\r\n",
        "    kind: .gltf,\r\n",
        "    gltf: .{\r\n",
        "        model: \"models/shinano.glb\",\r\n",
        "        camera: .{\r\n",
        "            distance: 2.2,\r\n",
        "            fovDeg: 35,\r\n",
        "        },\r\n",
        "        shading: \"toon\", // preserve shorthand byte-for-byte on Cancel & Undo!\r\n",
        "    },\r\n",
        "}\r\n",
    );
    let ws = TempCharacterWorkspace::new("p1_07_toon_short", char_rel, shorthand_hson);
    let mut project = EditorProject::load_directory(&ws.workspace_dir);
    let mut preview = CharacterPreviewState::default();
    preview.selected_character = Some("shinano_short".into());
    let mut composer = CharacterComposerState::default();
    composer.load_for_character(&project, "shinano_short");

    // 1. Fill Undo stack to `MAX_DOCUMENT_UNDO_ENTRIES` (80) while keeping `shading: "toon"` shorthand intact.
    for step in 0..MAX_DOCUMENT_UNDO_ENTRIES {
        composer
            .edit_gltf_camera_fov(&mut project, None, 25.0 + (step as f64) * 0.1, true)
            .expect("fill 80 undo entries");
    }
    let hdoc_80 = project.hson_document(char_rel).unwrap();
    assert_eq!(hdoc_80.undo_stack.len(), MAX_DOCUMENT_UNDO_ENTRIES);
    assert!(
        hdoc_80
            .source
            .contains("shading: \"toon\", // preserve shorthand byte-for-byte on Cancel & Undo!\r\n")
    );
    let oldest_80 = hdoc_80.undo_stack[0].clone();
    let shorthand_baseline = hdoc_80.source.clone();

    // 2. Scrub Toon `outlineWidth` across 15 frames (`committed: false`), then Cancel (`Escape`):
    //    must restore shorthand `"toon"` byte-for-byte with ZERO eviction from the 80-entry Undo stack!
    for i in 1..=15 {
        composer
            .edit_gltf_toon_outline(&mut project, Some(&mut preview), 1.0 + f64::from(i) * 0.1, false)
            .expect("scrub Toon outlineWidth from shorthand");
    }
    let mid_scrub_src = &project.hson_document(char_rel).unwrap().source;
    assert!(
        mid_scrub_src.contains("outlineWidth:"),
        "live scrub should preview promoted Toon map: {mid_scrub_src}"
    );
    assert!(composer.cancel_active_scrub(&mut project, Some(&mut preview)));

    let after_outline_cancel = project.hson_document(char_rel).unwrap();
    assert_eq!(after_outline_cancel.source, shorthand_baseline);
    assert_eq!(after_outline_cancel.undo_stack.len(), MAX_DOCUMENT_UNDO_ENTRIES);
    assert_eq!(after_outline_cancel.undo_stack[0], oldest_80);

    // 3. Scrub Toon `shadeColor` (`committed: false`) + Cancel (`Escape`) -> also restores shorthand `"toon"`!
    for i in 1..=10 {
        composer
            .edit_gltf_toon_rgb_color(
                &mut project,
                Some(&mut preview),
                "shadeColor",
                [0.5 + (i as f32) * 0.02, 0.5, 0.6],
                ChannelMask::RGB,
                false,
            )
            .expect("scrub Toon shadeColor from shorthand");
    }
    assert!(composer.cancel_active_scrub(&mut project, Some(&mut preview)));
    assert_eq!(project.hson_document(char_rel).unwrap().source, shorthand_baseline);
    assert_eq!(project.hson_document(char_rel).unwrap().undo_stack[0], oldest_80);

    // 4. Scrub Toon `shadeColor` (`committed: false` x 10) + Commit (`committed: true`), then 1 `Cmd+Z` Undo:
    //    single Undo step MUST restore shorthand `"toon"` byte-for-byte!
    for i in 1..=10 {
        composer
            .edit_gltf_toon_rgb_color(
                &mut project,
                Some(&mut preview),
                "shadeColor",
                [0.60 + (i as f32) * 0.01, 0.55, 0.68],
                ChannelMask::RGB,
                false,
            )
            .expect("scrub Toon shadeColor before commit");
    }
    composer
        .edit_gltf_toon_rgb_color(
            &mut project,
            Some(&mut preview),
            "shadeColor",
            [0.70, 0.55, 0.68],
            ChannelMask::RGB,
            true,
        )
        .expect("commit Toon shadeColor from shorthand");

    let committed_src = project.hson_document(char_rel).unwrap().source.clone();
    assert!(committed_src.contains("kind: \"toon\""));
    assert!(committed_src.contains("shadeColor: [0.7, 0.55, 0.68]"));
    assert!(!committed_src.replace("\r\n", "").contains('\n'));

    assert!(project.undo_hson(char_rel), "1-step Cmd+Z Undo after Toon promotion");
    composer.sync_from_project_working_copy(&project, Some(&mut preview));
    assert_eq!(
        project.hson_document(char_rel).unwrap().source,
        shorthand_baseline,
        "1 Cmd+Z Undo must restore shorthand `shading: \"toon\"` byte-for-byte"
    );

    // 5. Mounted panel UI verification: trigger `ScalarValueChange { committed: false }` + `ScalarEditCancelled`
    //    on `ComposerScalarRole::GltfToonOutline` and verify shorthand `"toon"` is restored byte-for-byte!
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        AssetPlugin::default(),
        bevy::scene::ScenePlugin,
        hiraku_petals::PetalsPlugin,
        EditorWidgetsPlugin,
    ))
    .init_asset::<Font>()
    .init_resource::<ButtonInput<KeyCode>>()
    .add_message::<RequestRedraw>()
    .insert_resource(project)
    .insert_resource(preview)
    .init_resource::<InputFocus>();
    register_character_composer(&mut app);
    {
        let mut comp = app.world_mut().resource_mut::<CharacterComposerState>();
        comp.right_mode = CharRightMode::Composer;
    }
    let _root = app
        .world_mut()
        .spawn_scene(char_composer_panel_scene())
        .expect("spawn composer scene for P1-07")
        .id();
    app.update();

    let outline_scalar = app
        .world_mut()
        .query::<(&ComposerScalarRole, &PetalsScalarParts)>()
        .iter(app.world())
        .find_map(|(r, parts)| (*r == ComposerScalarRole::GltfToonOutline).then_some(parts.root))
        .expect("mounted GltfToonOutline PetalsScalarInput");

    app.world_mut().trigger(ScalarValueChange {
        entity: outline_scalar,
        value: 2.6,
        formatted: "2.6".into(),
        committed: false,
    });
    app.update();
    assert!(
        app.world()
            .resource::<EditorProject>()
            .hson_document(char_rel)
            .unwrap()
            .source
            .contains("outlineWidth:")
    );

    app.world_mut().trigger(ScalarEditCancelled {
        entity: outline_scalar,
        restored_text: "1.2".into(),
    });
    app.update();
    assert_eq!(
        app.world()
            .resource::<EditorProject>()
            .hson_document(char_rel)
            .unwrap()
            .source,
        shorthand_baseline,
        "mounted ScalarEditCancelled on GltfToonOutline must restore shorthand `\"toon\"` byte-for-byte"
    );
}

#[test]
fn p0_d_first_save_enforces_create_only_against_late_external_disk_files_then_allows_subsequent_saves()
{
    let ws = TempCharacterWorkspace::new(
        "p0_d_first_save",
        "characters/alice.char.hson",
        CRLF_COMMENTED_ALICE_HSON,
    );
    let mut project = EditorProject::load_directory(&ws.workspace_dir);
    let mut preview = CharacterPreviewState::default();
    let mut composer = CharacterComposerState::default();

    // 1. Scaffold brand-new `"hero"` in memory (`characters/hero.char.hson` does NOT exist on disk yet)
    //    and customize its scale in the working copy.
    let hero_rel = composer
        .scaffold_new_character(
            &mut project,
            Some(&mut preview),
            "hero".into(),
            ActorKind::Layered2d,
        )
        .expect("scaffold hero in memory");
    assert_eq!(hero_rel, "characters/hero.char.hson");
    composer
        .edit_character_scale(&mut project, Some(&mut preview), 1.35, true)
        .expect("edit hero scale in memory");

    let expected_working = project.hson_document(&hero_rel).unwrap().source.clone();
    let hero_disk_path = ws.char_disk_path(&hero_rel);
    let chars_dir = hero_disk_path.parent().unwrap().to_path_buf();
    assert!(!hero_disk_path.exists());

    let assert_no_tmp_files = |dir: &std::path::Path| {
        let tmps: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(".hiraku_char_tmp_"))
            .collect();
        assert!(tmps.is_empty(), "must leave zero temp files behind: {tmps:?}");
    };

    // 2. Late external collision A: another process writes `characters/hero.char.hson` on disk
    //    AFTER scaffolding but BEFORE first Save.
    let external_exact =
        "// Externally created hero — MUST NEVER BE OVERWRITTEN!\r\n.{ name: \"hero\", slots: [\"external_slot\"] }\r\n";
    fs::write(&hero_disk_path, external_exact).expect("external write hero.char.hson");

    assert!(
        composer.save_character_to_disk(&mut project).is_err(),
        "Composer Save must refuse to overwrite externally created hero.char.hson on first Save"
    );
    assert!(
        CharacterDocument::flush_working_copy_to_disk(&mut project, &hero_rel).is_err(),
        "flush_working_copy_to_disk must refuse to overwrite externally created hero.char.hson on first Save"
    );
    assert_eq!(fs::read_to_string(&hero_disk_path).unwrap(), external_exact);
    assert_no_tmp_files(&chars_dir);
    assert!(project.hson_document(&hero_rel).unwrap().dirty);
    assert!(project.hson_document(&hero_rel).unwrap().disk_source.is_empty());
    assert_eq!(project.hson_document(&hero_rel).unwrap().source, expected_working);

    fs::remove_file(&hero_disk_path).expect("remove external hero.char.hson");

    // 3. Late external collision B: case-variant `characters/Hero.char.hson` AND distinct filename
    //    `characters/imported_rig.char.hson` carrying `name: "Hero"` on disk before first Save!
    let hero_upper_path = ws.char_disk_path("characters/Hero.char.hson");
    let external_upper =
        "// Externally created uppercase Hero.char.hson!\r\n.{ name: \"Hero\", slots: [\"upper\"] }\r\n";
    fs::write(&hero_upper_path, external_upper).expect("external write Hero.char.hson");

    assert!(
        composer.save_character_to_disk(&mut project).is_err(),
        "first Save must reject case-variant Hero.char.hson collision"
    );
    assert_eq!(fs::read_to_string(&hero_upper_path).unwrap(), external_upper);
    assert_no_tmp_files(&chars_dir);
    assert!(project.hson_document(&hero_rel).unwrap().dirty);
    assert_eq!(project.hson_document(&hero_rel).unwrap().source, expected_working);
    fs::remove_file(&hero_upper_path).expect("remove external Hero.char.hson");

    let imported_rig_path = ws.char_disk_path("characters/imported_rig.char.hson");
    let external_same_id =
        "// Different filename but conflicting character ID\r\n.{ name: \"Hero\", slots: [\"rig\"] }\r\n";
    fs::write(&imported_rig_path, external_same_id).expect("external write imported_rig.char.hson");
    assert!(
        composer.save_character_to_disk(&mut project).is_err(),
        "first Save must reject conflicting character ID in another .char.hson file"
    );
    assert_eq!(fs::read_to_string(&imported_rig_path).unwrap(), external_same_id);
    assert_no_tmp_files(&chars_dir);
    fs::remove_file(&imported_rig_path).expect("remove imported_rig.char.hson");

    // 4. Once external collisions are absent, 1st Save succeeds cleanly via non-replacing link,
    //    and subsequent edits + 2nd Save succeed cleanly via normal atomic replacement!
    assert!(
        composer
            .save_character_to_disk(&mut project)
            .expect("1st Save succeeds when no external collision exists")
    );
    assert_eq!(fs::read_to_string(&hero_disk_path).unwrap(), expected_working);
    assert!(!project.hson_document(&hero_rel).unwrap().dirty);
    assert!(!project.hson_document(&hero_rel).unwrap().disk_source.is_empty());
    assert_no_tmp_files(&chars_dir);

    // Direct `save_to_project(..., None)` (`create_only = true`) also refuses to clobber existing `hero.char.hson`.
    let dup_doc = CharacterDocument::new_with_kind("Hero", ActorKind::Layered2d);
    assert!(dup_doc.save_to_project(&project.root, None).is_err());
    assert_eq!(fs::read_to_string(&hero_disk_path).unwrap(), expected_working);

    // 2nd Save after further Composer edits updates `hero.char.hson` atomically.
    composer
        .edit_character_scale(&mut project, Some(&mut preview), 1.75, true)
        .expect("edit hero scale before 2nd Save");
    let expected_second = project.hson_document(&hero_rel).unwrap().source.clone();
    assert!(
        composer
            .save_character_to_disk(&mut project)
            .expect("2nd Save succeeds via atomic replacement")
    );
    assert_eq!(fs::read_to_string(&hero_disk_path).unwrap(), expected_second);
    assert!(!project.hson_document(&hero_rel).unwrap().dirty);
    assert_no_tmp_files(&chars_dir);
}

#[test]
fn p0_03_and_p1_01_create_only_ownership_is_unified_across_scaffolding_race_save_all_and_composer_save()
{
    let ws = TempCharacterWorkspace::new(
        "p0_03_p1_01_unified",
        "characters/alice.char.hson",
        CRLF_COMMENTED_ALICE_HSON,
    );
    let mut project = EditorProject::load_directory(&ws.workspace_dir);
    let mut preview = CharacterPreviewState::default();
    let mut composer = CharacterComposerState::default();

    // 1. P0-03 race window: simulate an external process creating `characters/raced.char.hson`
    //    right BEFORE `create_new_hson_working_copy` executes. `create_new_hson_working_copy` MUST
    //    NOT adopt the external file as `disk_source`, MUST keep `create_only_until_saved == true`,
    //    and `project.save_all_dirty()` MUST refuse to overwrite the external file!
    let raced_rel = "characters/raced.char.hson";
    let raced_disk_path = ws.char_disk_path(raced_rel);
    let external_raced =
        "// Late external raced.char.hson created during scaffolding race!\r\n.{ name: \"raced\", slots: [\"ext\"] }\r\n";
    fs::write(&raced_disk_path, external_raced).expect("write external raced.char.hson");

    let scaffolded_raced = CharacterDocument::new_with_kind("raced", ActorKind::Layered2d).to_hson();
    project
        .create_new_hson_working_copy(raced_rel, &scaffolded_raced)
        .expect("create_new_hson_working_copy preserves create-only ownership");
    {
        let hdoc = project.hson_document(raced_rel).unwrap();
        assert!(hdoc.create_only_until_saved);
        assert!(hdoc.dirty);
        assert!(hdoc.disk_source.is_empty());
    }
    // Subsequent working-copy syncs / edits must ALSO preserve `create_only_until_saved == true`!
    project
        .sync_hson_working_copy(raced_rel, &scaffolded_raced)
        .expect("sync_hson_working_copy keeps create_only_until_saved");
    assert!(project.hson_document(raced_rel).unwrap().create_only_until_saved);

    assert!(
        project.save_all_dirty().is_err(),
        "save_all_dirty must reject overwriting late external raced.char.hson"
    );
    assert!(
        CharacterDocument::flush_working_copy_to_disk(&mut project, raced_rel).is_err(),
        "flush_working_copy_to_disk must also reject overwriting late external raced.char.hson"
    );
    assert_eq!(fs::read_to_string(&raced_disk_path).unwrap(), external_raced);
    project.hson_documents.remove(raced_rel);
    fs::remove_file(&raced_disk_path).expect("clean up raced.char.hson");

    // 2. P1-01 mixed persistence A: `Scaffold Hero -> project.save_all_dirty() -> Edit Hero -> Composer Save`
    //    must share `HsonDocument::create_only_until_saved` and succeed cleanly!
    let hero_rel = composer
        .scaffold_new_character(
            &mut project,
            Some(&mut preview),
            "Hero".into(),
            ActorKind::Layered2d,
        )
        .expect("scaffold Hero");
    assert_eq!(hero_rel, "characters/hero.char.hson");
    assert!(project.hson_document(&hero_rel).unwrap().create_only_until_saved);

    let saved_count = project
        .save_all_dirty()
        .expect("1st persistence via project.save_all_dirty()");
    assert_eq!(saved_count, 1);
    assert!(!project.hson_document(&hero_rel).unwrap().create_only_until_saved);
    assert!(!project.hson_document(&hero_rel).unwrap().dirty);

    composer
        .edit_character_scale(&mut project, Some(&mut preview), 1.6, true)
        .expect("edit Hero scale after Save All");
    let expected_after_composer_save = project.hson_document(&hero_rel).unwrap().source.clone();
    assert!(
        composer
            .save_character_to_disk(&mut project)
            .expect("subsequent Composer Save after Save All must succeed cleanly")
    );
    assert_eq!(
        fs::read_to_string(ws.char_disk_path(&hero_rel)).unwrap(),
        expected_after_composer_save
    );

    // 3. P1-01 unified duplicate-character-ID check in `project.save_all_dirty()`:
    //    `Scaffold Mage -> external creates characters/sub/imported_rig.char.hson with name: "Mage" -> save_all_dirty()`
    //    must reject the duplicate character ID without writing `characters/mage.char.hson`!
    let mage_rel = composer
        .scaffold_new_character(
            &mut project,
            Some(&mut preview),
            "Mage".into(),
            ActorKind::Layered2d,
        )
        .expect("scaffold Mage");
    assert_eq!(mage_rel, "characters/mage.char.hson");
    let sub_rig_path = ws.char_disk_path("characters/sub/imported_rig.char.hson");
    fs::create_dir_all(sub_rig_path.parent().unwrap()).expect("create characters/sub");
    let external_mage_rig =
        "// Nested external file declaring duplicate character ID `Mage`\r\n.{ name: \"Mage\", slots: [\"robe\"] }\r\n";
    fs::write(&sub_rig_path, external_mage_rig).expect("write external imported_rig.char.hson");

    assert!(
        project.save_all_dirty().is_err(),
        "save_all_dirty must run recursive charactersDir duplicate character-ID check on create-only .char.hson"
    );
    assert!(
        !ws.char_disk_path(&mage_rel).exists(),
        "rejected create-only save_all_dirty must not write characters/mage.char.hson"
    );
    assert_eq!(fs::read_to_string(&sub_rig_path).unwrap(), external_mage_rig);
    assert!(project.hson_document(&mage_rel).unwrap().create_only_until_saved);
    assert!(project.hson_document(&mage_rel).unwrap().dirty);
}
