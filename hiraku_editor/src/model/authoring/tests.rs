use super::*;
use ProfileValueKind as Kind;
use ScriptDomain::{Story, Ui};
use TypeResolution::{Ambiguous, Known, Unknown};

fn op(domain: ScriptDomain, name: &str) -> &'static OperationSpec {
    engine_catalog()
        .operation_by_callee(domain, name)
        .unwrap_or_else(|| panic!("missing {domain:?} {name}"))
}

#[test]
fn domains_filter_private_and_removed_names() {
    let catalog = engine_catalog();
    assert!(std::ptr::eq(catalog, engine_catalog()));
    for domain in [Story, Ui] {
        for name in [
            "intrinsics",
            "intrinsics.engine.actorIdentity",
            "profile.read_raw",
            "profile.write_any",
            "__uiModalClose",
            "story.save",
            "ui.open_any",
        ] {
            assert!(!catalog.is_engine_symbol(domain, name), "{name}");
        }
        for entry in catalog.operations_for_domain(domain) {
            assert_eq!(entry.domain, domain);
            assert!(
                !entry
                    .callee
                    .split('.')
                    .any(|s| s == "intrinsics" || s.starts_with("__"))
            );
            assert_eq!(catalog.operation(entry.id).unwrap().callee, entry.callee);
            assert_eq!(
                catalog.signature(entry.signature.id).unwrap().return_type,
                entry.signature.return_type
            );
        }
        assert_eq!(
            catalog.is_engine_symbol(domain, "storage.setSuspendSlot"),
            domain == Story
        );
        assert_eq!(catalog.is_engine_symbol(domain, "char"), domain == Story);
        assert_eq!(catalog.is_engine_symbol(domain, "screen"), domain == Ui);
        for name in [
            "storage.peekSlot",
            "storage.details",
            "storage.saveTitled",
            "storage.setComment",
            "storage.copy",
            "storage.move",
        ] {
            assert_eq!(
                catalog.is_engine_symbol(domain, name),
                domain == Ui,
                "{name}"
            );
        }
        for name in ["profile.read", "profile.write"] {
            assert_eq!(op(domain, name).signature.type_parameters, ["T"]);
            assert_eq!(
                op(domain, name).signature.params[0].kind,
                ParamValueKind::ProfileKey
            );
        }
    }
}

fn synchronous(c: &ExecutionContract) {
    assert!(
        !c.allows_await()
            && !c.allows_deferred_handle()
            && !c.allows_commit()
            && !c.allows_cancel(),
        "{c:?}"
    );
}

#[test]
fn synchronous_calls_and_queued_effects_cannot_split() {
    for name in [
        "profile.write",
        "storage.save",
        "storage.load",
        "storage.delete",
        "storage.setSuspendSlot",
        "ui.set",
        "printer.clear",
        "printer.show",
        "printer.keep",
        "printer.speed",
        "story.markScene",
        "story.markOrigin",
        "story.sceneTitles",
        "story.input",
        "audio.stopVoice",
        "audio.pauseVoice",
        "audio.resumeVoice",
        "playback.playGuide",
        "scene.startShake",
        "scene.stopShake",
        "adjustSetting",
        "exit",
        "log",
        "story.goto",
        "story.call",
    ] {
        let c = &op(Story, name).execution;
        synchronous(c);
        assert!(
            matches!(c.result, ResultContract::Unit | ResultContract::Never),
            "{name} {c:?}"
        );
        assert!(!c.allows_result_binding());
    }
    for name in ["story.withClickSkip", "story.withInput", "ui.withRole"] {
        let c = &op(Story, name).execution;
        synchronous(c);
        assert!(c.requires_trailing_block);
    }
    for name in [
        "storage.save",
        "storage.load",
        "storage.delete",
        "storage.saveTitled",
        "storage.setComment",
        "storage.copy",
        "storage.move",
        "ui.open",
    ] {
        let c = &op(Ui, name).execution;
        synchronous(c);
        assert!(c.is_ui_effect(), "{name} {c:?}");
    }
    for (domain, name) in [
        (Story, "profile.read"),
        (Story, "storage.exists"),
        (Story, "storage.thumbnail"),
        (Story, "storage.problem"),
        (Story, "display.screenEffects"),
        (Story, "randomInt"),
        (Story, "ui.open"),
        (Ui, "storage.peekSlot"),
        (Ui, "storage.details"),
        (Ui, "profile.read"),
    ] {
        let c = &op(domain, name).execution;
        synchronous(c);
        assert!(
            c.allows_result_binding() && matches!(c.result, ResultContract::Value(_)),
            "{name} {c:?}"
        );
    }
}

#[test]
fn chains_follow_actual_receivers() {
    let cat = engine_catalog();
    for name in ["bg", "delay", "printer.hide", "stage.open", "ui.mount"] {
        let c = &op(Story, name).execution;
        assert!(
            c.allows_await()
                && c.allows_commit()
                && c.allows_deferred_handle()
                && !c.allows_cancel(),
            "{name} {c:?}"
        );
    }
    let actor = &op(Story, "char").execution;
    assert!(!actor.allows_await() && !actor.allows_commit());
    assert!(
        cat.evaluate_chain_contract("char", &["show", "time"])
            .unwrap()
            .allows_await()
    );
    let reveal = &op(Story, "printer.waitForReveal").execution;
    assert!(reveal.allows_cancel() && reveal.allows_await() && !reveal.allows_commit());
    let load = cat
        .evaluate_chain_contract("stage.open", &["commit"])
        .unwrap();
    assert!(load.allows_cancel() && load.allows_deferred_handle() && !load.allows_commit());
    assert!(
        matches!(load.result,ResultContract::Operation {ref operation_type,..} if operation_type=="StageLoadOperation")
    );
    assert!(
        !cat.evaluate_chain_contract("stage.open", &["commit", "await"])
            .unwrap()
            .allows_await()
    );
    assert!(
        cat.evaluate_chain_contract("stage.open", &["cancel"])
            .is_none()
    );
    let timer = &op(Story, "clock.countdown").execution;
    assert!(timer.allows_commit() && !timer.allows_await() && !timer.allows_deferred_handle());
    assert!(
        !cat.evaluate_chain_contract("clock.countdown", &["commit"])
            .unwrap()
            .allows_await()
    );
}

#[test]
fn presentation_and_fluent_metadata() {
    let cat = engine_catalog();
    for domain in [Story, Ui] {
        for op in cat.operations_for_domain(domain) {
            assert!(
                !op.presentation.title.is_empty() && !op.presentation.title.contains('.'),
                "{}",
                op.callee
            );
            assert!(!op.presentation.subtitle.is_empty());
            assert!(
                op.signature
                    .params
                    .iter()
                    .all(|p| !p.label.is_empty() && !p.name.is_empty()),
                "{}",
                op.callee
            );
        }
    }
    for (name, title) in [
        ("scene.picture", "Show Picture"),
        ("scene.curtain", "Screen Curtain"),
        ("stage.open", "Open 3D Stage"),
        ("ui.mount", "Mount UI Overlay"),
        ("profile.read", "Read Persistent Profile"),
        ("storage.setSuspendSlot", "Suspend Policy"),
    ] {
        assert_eq!(op(Story, name).presentation.title, title);
    }
    let slot = &op(Story, "storage.setSuspendSlot").signature.params[0];
    assert!(slot.optional && slot.nullable && slot.kind == ParamValueKind::SaveSlot);
    assert_eq!(
        op(Story, "bg").signature.params[0].asset_hint,
        AssetHint::Texture
    );
    let actor = cat.constructor_by_callee("char").unwrap();
    let clip = cat.method_by_name(&actor.builder_type, "clip").unwrap();
    let p = &clip.signature.params[0];
    assert!(p.nullable && !p.optional);
    assert_eq!(cat.method(clip.id).unwrap().name, "clip");
    assert_eq!(
        cat.type_ref(cat.type_id("Actor").unwrap())
            .unwrap()
            .as_str(),
        "Actor"
    );
    assert!(cat.enum_by_name("Easing").is_some());
}

#[test]
fn keys_use_separate_rules_and_sorted_groups() {
    for key in ["", " ", "\t\n"] {
        assert!(validate_profile_key(key).is_err());
    }
    for key in ["", " ", "..", "quick.1", "slot 1", "a/b", "星"] {
        assert!(validate_save_slot_key(key).is_err());
    }
    for key in ["quick_1", "A-b", "continue"] {
        assert_eq!(validate_save_slot_key(key), Ok(key));
    }
    for key in [
        "gallery/source/cg_01",
        "hiraku/read/story/0",
        "prefs/ask_exit",
        " 星 ",
    ] {
        assert_eq!(validate_profile_key(key), Ok(key));
    }
    let groups = group_profile_keys_by_prefix([
        "prefs/b",
        "prefs/a",
        "prefs/a",
        "root",
        "gallery/source/cg_01",
    ]);
    assert_eq!(groups["prefs"], ["prefs/a", "prefs/b"]);
    assert_eq!(groups[""], ["root"]);
    assert_eq!(groups["gallery/source"], ["gallery/source/cg_01"]);
}

fn add(index: &mut AuthoringIndex, path: &str, source: &str) {
    assert!(index.upsert_document(path, source, 1));
    assert!(
        !index.documents[path].stale_on_parse_error,
        "{:?}",
        hiraku_script::parse_program(source).err()
    );
}

#[test]
fn story_and_ui_share_typed_facts_and_roles() {
    let mut idx = AuthoringIndex::default();
    add(
        &mut idx,
        "entry.hks",
        r#"
// profile.write("fake", true)
let note = "profile.write(\"fake\", true)"
let ready: Bool? = profile.read("ready")
if profile.read<Bool>("route_a") ?: false {
    choice {
        option("Continue") {
            profile.write("shared/key", true)
            storage.save("continue")
        }
    }
}
ui.set(.dialogue, @ui.dialogue.view)
"#,
    );
    add(
        &mut idx,
        "ui/dialogue.hks",
        r#"
global fn view(hero: String) -> UiNode {
    screen {
        button().onClick(fn() {
            profile.write("prefs/ask_exit", false)
            let count = profile.read<Int>("shared/key") ?: 0
            storage.copy("continue", "quick_1")
            storage.move("quick_1", "bad/slot")
        }).onChange(fn(v) { profile.write("changed", v) })
        button().onClick { profile.write("cg/01", true) }
    }
}
"#,
    );
    assert_eq!(idx.documents["entry.hks"].domain, Story);
    assert_eq!(idx.documents["ui/dialogue.hks"].domain, Ui);
    assert!(!idx.profile_keys.contains_key("fake"));
    for key in ["ready", "route_a", "prefs/ask_exit", "cg/01"] {
        assert_eq!(idx.profile_keys[key].inferred_type, Known(Kind::Bool));
    }
    assert_eq!(idx.profile_keys["changed"].inferred_type, Unknown);
    let shared = &idx.profile_keys["shared/key"];
    assert_eq!(shared.inferred_type, Ambiguous(vec![Kind::Bool, Kind::Int]));
    assert_eq!(shared.default_fallbacks_seen, ["0"]);
    assert_eq!(shared.occurrences[1].domain, Ui);
    assert_eq!(idx.save_slots["continue"].occurrences.len(), 2);
    assert_eq!(idx.save_slots["quick_1"].occurrences.len(), 2);
    assert!(!idx.save_slots["bad/slot"].is_valid_key);
    assert_eq!(
        idx.save_slots["bad/slot"].occurrences[0].operation,
        "storage.move"
    );
    let screen = &idx.ui_screens["@root.ui.dialogue.view"];
    assert_eq!(screen.relative_selector, "@ui.dialogue.view");
    assert_eq!(screen.roles, ["dialogue"]);
    assert_eq!(screen.params[0].name, "hero");
}

#[test]
fn type_evidence_respects_scope_and_fallback_text() {
    let mut idx = AuthoringIndex::default();
    let source = r#"
global var score: Int
let language = profile.read("language") ?: "ja"
let volume = profile.read("volume") ?: 1.5
let count = profile.read("count") ?: 0
let mystery = profile.read("mystery")
profile.write("unknown", someCall())
profile.write("score", score)
profile.write("text", "hero")
profile.write("level", -3)
profile.write("fraction", 0.75)
profile.write<Badge>("badge", unknown)
fn helper(mentor: Bool) {
    let amount = 2
    profile.write("local", amount)
    profile.write("mentor", mentor)
}
profile.write("outside", amount)
"#;
    add(&mut idx, "entry.hks", source);
    for (key, ty) in [
        ("language", Kind::String),
        ("volume", Kind::Float),
        ("count", Kind::Int),
        ("score", Kind::Int),
        ("text", Kind::String),
        ("level", Kind::Int),
        ("fraction", Kind::Float),
        ("badge", Kind::Custom("Badge".into())),
        ("local", Kind::Int),
        ("mentor", Kind::Bool),
    ] {
        assert_eq!(idx.profile_keys[key].inferred_type, Known(ty), "{key}");
    }
    assert_eq!(
        idx.profile_keys["language"].default_fallbacks_seen,
        ["\"ja\""]
    );
    for key in ["unknown", "mystery", "outside"] {
        assert_eq!(idx.profile_keys[key].inferred_type, Unknown);
    }
    assert!(idx.globals["score"][0].mutable);
    let visible = |offset| {
        idx.script_variables_at("entry.hks", offset)
            .into_iter()
            .map(|v| v.name.as_str())
            .collect::<Vec<_>>()
    };
    assert!(visible(source.find("let amount")).contains(&"mentor"));
    assert!(!visible(source.find("let amount")).contains(&"amount"));
    assert!(visible(source.find("\"local\"")).contains(&"amount"));
    assert!(!visible(None).contains(&"mentor"));
}

#[test]
fn edits_preserve_last_good_facts_and_prune_stale_symbols() {
    let mut idx = AuthoringIndex::default();
    let path = "entry.hks";
    let source = "profile.write(\"cg/01\", true)";
    add(&mut idx, path, source);
    assert!(!idx.upsert_document(path, source, 2));
    assert_eq!(idx.index_generation, 1);
    assert_eq!(idx.documents[path].source_revision, 2);
    assert!(idx.upsert_document(path, "profile.write(", 3));
    assert!(idx.documents[path].stale_on_parse_error);
    assert!(idx.profile_keys.contains_key("cg/01"));
    assert!(!idx.upsert_document(path, "profile.write(", 4));
    assert!(idx.upsert_document(path, "storage.save(\"continue\")", 5));
    assert_eq!(idx.index_generation, 3);
    assert!(!idx.documents[path].stale_on_parse_error);
    assert!(idx.profile_keys.is_empty());
    assert!(idx.remove_document(path));
    assert!(idx.save_slots.is_empty());
    assert!(!idx.remove_document(path));
    assert!(idx.upsert_document(path, "let x =", 6));
    assert!(idx.documents[path].stale_on_parse_error);
    assert!(idx.profile_keys.is_empty());
}

#[test]
fn resolve_local_export_alias_and_destructured_functions() {
    let mut idx = AuthoringIndex::default();
    let path = "scripts/entry.hks";
    add(
        &mut idx,
        "scripts/common.hks",
        r#"fn privateHelper() {}
global fn fadeOut(duration: Duration) {}
global fn getFlag(key: String) -> Bool { true }
global fn setFlag(key: String, value: Bool) {}
"#,
    );
    add(&mut idx, "shared.hks", "global fn helper() {}");
    add(
        &mut idx,
        path,
        r#"let common = @root.scripts.common
let .{ getFlag, setFlag } = @root.scripts.common
fn helper<T>(value: T) -> T { value }
"#,
    );
    let functions = &idx.functions;
    let resolve = |name| functions.resolve_project_call(path, name).unwrap();
    assert_eq!(resolve("helper").line, 3);
    assert_eq!(resolve("helper").type_parameters, ["T"]);
    assert_eq!(resolve("@super.shared.helper").path, "shared.hks");
    for callee in [
        "@common.fadeOut",
        "@root.scripts.common.fadeOut",
        "common.fadeOut",
    ] {
        let f = resolve(callee);
        assert_eq!(f.line, 2);
        assert_eq!(f.params[0].ty.as_str(), "Duration");
        assert!(!f.execution.allows_result_binding());
        assert!(
            f.span
                .str_slice("fn privateHelper() {}\nglobal fn fadeOut(duration: Duration) {}")
                .contains("fadeOut")
        );
    }
    assert_eq!(resolve("getFlag").return_type.as_str(), "Bool");
    assert!(resolve("getFlag").execution.allows_result_binding());
    assert_eq!(resolve("setFlag").params[1].ty.as_str(), "Bool");
    assert!(
        functions
            .resolve_project_call(path, "common.privateHelper")
            .is_none()
    );
    assert!(
        functions
            .resolve_project_call(path, "profile.write")
            .is_none()
    );
    assert_eq!(functions.callable_functions_for(path).count(), 5);
}

#[test]
fn project_sync_batches_changes() {
    let mut idx = AuthoringIndex::default();
    let mut project = crate::model::EditorProject::load_embedded_demo();
    project.documents.clear();
    for (path, source) in [
        ("entry.hks", "profile.write(\"story\", 1)"),
        ("ui/menu.hks", "global fn view() -> UiNode { screen {} }"),
        ("notes.txt", ""),
    ] {
        project.documents.insert(
            path.into(),
            crate::model::ScriptDocument::from_source_lazy(path.into(), source.into(), false),
        );
    }
    assert!(idx.sync_project(&project));
    assert_eq!(idx.documents.len(), 2);
    assert_eq!(idx.ui_screens.len(), 1);
    assert!(!idx.sync_project(&project));
    assert_eq!(idx.index_generation, 1);
    project.documents.remove("entry.hks");
    assert!(idx.sync_project(&project));
    assert!(idx.profile_keys.is_empty());
}

#[test]
fn nested_expressions_and_scoped_callbacks() {
    let mut idx = AuthoringIndex::default();
    add(
        &mut idx,
        "scripts/route_a.hks",
        r#"
fn check() -> Bool {
    var enabled: Bool = false
    while !(profile.read<Bool>("stop") ?: false) {
        enabled = profile.read("enabled") ?: false
        let data = .{ items: [profile.read<Int>("list") ?: 1] }
        let pair = (profile.read<String>("first"), storage.exists("quick_1"))
        when profile.read<Int>("number") {
            .some(n) -> profile.write("inside", n),
            .none -> storage.delete("old"),
        }
        break
    }
    return enabled && (profile.read("answer") ?: true)
}
"#,
    );
    for key in ["stop", "enabled", "answer"] {
        assert_eq!(idx.profile_keys[key].inferred_type, Known(Kind::Bool));
    }
    for key in ["list", "number"] {
        assert_eq!(idx.profile_keys[key].inferred_type, Known(Kind::Int));
    }
    assert_eq!(idx.profile_keys["first"].inferred_type, Known(Kind::String));
    assert_eq!(idx.profile_keys["inside"].inferred_type, Unknown);
    assert_eq!(idx.save_slots.len(), 2);
}

#[test]
fn changing_global_type_reclassifies_unedited_uses() {
    let mut idx = AuthoringIndex::default();
    add(
        &mut idx,
        "scripts/route_a.hks",
        r#"profile.write("score", score)"#,
    );
    add(&mut idx, "state.hks", "global var score: Int");
    assert_eq!(idx.profile_keys["score"].inferred_type, Known(Kind::Int));
    idx.upsert_document("state.hks", "global var score: Float", 2);
    assert_eq!(idx.profile_keys["score"].inferred_type, Known(Kind::Float));
    idx.remove_document("state.hks");
    assert_eq!(idx.profile_keys["score"].inferred_type, Unknown);
}

#[test]
fn storage_arguments_omit_null_and_non_slot_strings() {
    let mut idx = AuthoringIndex::default();
    add(
        &mut idx,
        "entry.hks",
        r#"
storage.setSuspendSlot()
storage.setSuspendSlot(null)
storage.setSuspendSlot("continue")
storage.load(slot: "quick_1")
storage.thumbnail("quick_1")
storage.problem("quick_1")
"#,
    );
    add(
        &mut idx,
        "ui/menu.hks",
        r#"
global fn view() -> UiNode {
    button().onClick {
        storage.saveTitled("continue", "title")
        storage.setComment("continue", "comment")
        storage.peekSlot("continue")
        storage.details("continue")
    }
}
"#,
    );
    assert_eq!(idx.save_slots.len(), 2);
    assert_eq!(idx.save_slots["continue"].occurrences.len(), 5);
    assert_eq!(idx.save_slots["quick_1"].occurrences.len(), 3);
}

#[test]
fn engine_catalog_trailing_body_role_and_harvested_user_schemas_unify_cleanly() {
    use hiraku_engine::authoring::AssetHint;
    use hiraku_schema::{
        ArgProjection, AssetKind, CallableRole, ColorEncoding, ParameterOmission, PropertySubType,
    };

    let catalog = engine_catalog();

    // 1. Trailing-body dispatch is 100% driven by `CallableRole::TrailingBody` on `InvocationSchema`
    //    (Astra §9.2 — zero hardcoded `"story.withClickSkip" | "story.withInput" | "ui.withRole"` match).
    for (dom, callee, expected_trailing) in [
        (Story, "story.withClickSkip", true),
        (Story, "story.withInput", true),
        (Story, "ui.withRole", true),
        (Story, "story.input", false),
        (Story, "profile.write", false),
        (Story, "ui.open", false),
    ] {
        assert_eq!(
            op(dom, callee).execution.requires_trailing_block,
            expected_trailing,
            "unexpected trailing-body flag for {dom:?} `{callee}`"
        );
        let inv = catalog
            .invocation_schema(dom, callee)
            .unwrap_or_else(|| panic!("missing InvocationSchema for {callee}"));
        let has_role = inv.role == CallableRole::TrailingBody
            || inv
                .overloads
                .iter()
                .any(|ov| ov.params.iter().any(|p| p.is_trailing_callable));
        assert_eq!(has_role, expected_trailing);
    }

    // 2. Authoritative parameter names, asset hints, and defaults flow from `universal_schema_bundle`
    //    without any hardcoded `(callee, index)` table in `signatures.rs`.
    assert_eq!(op(Story, "bg").signature.params[0].name, "texture");
    assert_eq!(
        op(Story, "bg").signature.params[0].asset_hint,
        AssetHint::Texture
    );
    assert_eq!(op(Story, "char").signature.params[0].name, "name");
    assert_eq!(
        op(Story, "char").signature.params[0].asset_hint,
        AssetHint::Character
    );
    assert_eq!(op(Story, "sfx").signature.params[0].name, "path");
    assert_eq!(
        op(Story, "sfx").signature.params[0].asset_hint,
        AssetHint::Sfx
    );
    assert_eq!(
        op(Ui, "storage.saveTitled").signature.params[0].kind,
        ParamValueKind::SaveSlot
    );

    // 3. `DocumentFacts` binds out-of-order named arguments via `bind_call_shape`!
    let mut idx = AuthoringIndex::default();
    add(
        &mut idx,
        "ui/save_menu.hks",
        r#"
global fn view() -> UiNode {
    button().onClick {
        storage.saveTitled(title: "Chapter 1", slot: "named_slot_7")
    }
}
"#,
    );
    assert!(
        idx.save_slots.contains_key("named_slot_7"),
        "named `slot:` argument must bind to param 0 via `bind_call_shape`"
    );
    assert!(
        !idx.save_slots.contains_key("Chapter 1"),
        "`title:` argument at position 0 must not misbind to `slot`"
    );

    // 4. `harvest_script_module_schemas` flows user `global fn` / `global struct` `@:range`, `@:asset`,
    //    `@:colorSlice`, `@:role(.trailingBody)`, `///` docs, and `= const` defaults directly into
    //    `VersionedResolvedCatalog` (`idx.resolved_catalog`) and bumps catalog version monotonically!
    let v0 = idx.resolved_catalog.version();
    add(
        &mut idx,
        "fx/stingers.hks",
        r#"
/// Flashes an elemental aura and plays an SFX stinger.
@:colorSlice(id: "color", label: "Color", start: 2, channels: 4, space: .srgb, encoding: .byte255, alpha: true)
global fn triggerAura(
    @:asset(.sfx) cue: String,
    @:range(0.0, 2.0, soft: (0.0, 1.0), step: 0.05) intensity: Float = 0.5,
    r: Int = 255,
    g: Int = 180,
    b: Int = 90,
    a: Int = 255,
) {
}

/// Scoped aura wrapper with trailing body.
@:role(.trailingBody)
global fn withCinemaScope(letterbox: Bool = true, body: () -> Unit) {
    body()
}
"#,
    );
    let v1 = idx.resolved_catalog.version();
    assert!(v1 > v0, "expected VersionedResolvedCatalog version bump");

    let resolved_aura = idx
        .resolved_catalog
        .resolve_invocation(Story, "startup.hks", "@fx.stingers.triggerAura", Some(&idx))
        .expect("resolve harvested @fx.stingers.triggerAura");
    assert_eq!(
        resolved_aura.doc.as_deref(),
        Some("Flashes an elemental aura and plays an SFX stinger.")
    );
    let ov = &resolved_aura.overloads[0];
    assert_eq!(ov.projections.len(), 3, "cue + intensity + composite color");
    assert_eq!(
        ov.projections[0].property.subtype,
        PropertySubType::AssetPath(AssetKind::Sfx)
    );
    let intensity_num = ov.projections[1].property.numeric.expect("numeric policy");
    assert_eq!(intensity_num.authoring.soft_min, Some(0.0));
    assert_eq!(intensity_num.authoring.soft_max, Some(1.0));
    assert_eq!(intensity_num.authoring.hard_max, Some(2.0));
    assert_eq!(
        ov.params[1].omission,
        ParameterOmission::DefaultConst(hiraku_schema::PropertyLiteral::float(0.5))
    );
    assert!(matches!(
        ov.projections[2].projection,
        ArgProjection::Composite { ref channels } if channels.len() == 4
    ));
    assert_eq!(
        ov.projections[2].property.subtype,
        PropertySubType::ColorSrgb {
            alpha: true,
            encoding: ColorEncoding::Byte255,
        }
    );

    let resolved_scope = idx
        .resolved_catalog
        .resolve_invocation(Story, "startup.hks", "@fx.stingers.withCinemaScope", Some(&idx))
        .expect("resolve harvested @fx.stingers.withCinemaScope");
    assert_eq!(resolved_scope.role, CallableRole::TrailingBody);
}
