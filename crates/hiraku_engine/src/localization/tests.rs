use super::*;

pub(crate) struct Project(std::path::PathBuf);

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(crate) fn project(catalog: Option<&str>) -> (Project, HdpVfs) {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let directory = std::env::temp_dir().join(format!("hiraku-localization-{}-{}", std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join("settings.hson"), r#".{localization: .{original: "zh-CN", languages: [
        .{id: "zh-CN", name: "简体中文"}, .{id: "zh-TW", name: "繁體中文"}, .{id: "zh-HK", name: "香港", fallback: "zh-TW"},
    ]}}"#).unwrap();
    if let Some(catalog) = catalog {
        std::fs::write(directory.join("localization.csv"), catalog).unwrap();
    }
    let vfs = HdpVfs::new_with_config(&directory, "settings.hson", "startup.hks");
    (Project(directory), vfs)
}

#[test]
fn switching_resolves_fallbacks_and_failed_switches_keep_the_previous_language() {
    let (_directory, vfs) = project(Some("\u{feff}id,original,zh-TW,zh-HK\nline.1,你好,你好,你好呀\nline.2,再见,再見,\n"));
    let mut localization = Localization::load(&vfs, Some("zh-HK"), None).unwrap();
    assert_eq!(localization.language(), "zh-HK");
    assert_eq!(localization.translate(Some("line.1"), "你好"), "你好呀");
    assert_eq!(localization.translate(Some("line.2"), "再见"), "再見", "zh-HK falls back to zh-TW");
    assert_eq!(localization.translate(Some("unknown"), "源"), "源");
    assert_eq!(localization.translate(None, "源"), "源");

    let revision = localization.revision;
    assert!(localization.switch(&vfs, "en").is_err());
    assert_eq!((localization.language(), localization.revision), ("zh-HK", revision));
    localization.switch(&vfs, "zh-CN").unwrap();
    assert_eq!(localization.translate(Some("line.2"), "再见"), "再见", "the original language reads scripts");
    assert_ne!(localization.revision, revision);
}

#[test]
fn undeclared_preferences_select_the_original_and_translations_need_a_catalog() {
    let (_directory, vfs) = project(None);
    let localization = Localization::load(&vfs, Some("fr"), Some("fr")).unwrap();
    assert_eq!(localization.language(), "zh-CN");
    assert!(Localization::load(&vfs, Some("zh-TW"), None).is_err());
}

#[test]
fn story_effects_stay_original_while_presentation_translates_frozen_values_and_follows_a_switch() {
    use crate::script::{capabilities::StoryEffect, story::{StoryRuntime, StoryRuntimeEvent, compile_story_bytecode}};
    let speaker_id = hiraku_script::hir::auto_text_id("爱丽丝");
    let hi_id = hiraku_script::hir::auto_text_id("你好，#env.name");
    let csv = format!("id,original,zh-TW\n{hi_id},你好，#env.name,妳好，#env.name！\n{speaker_id},爱丽丝,愛麗絲\n");
    let (_directory, vfs) = project(Some(&csv));
    let mut localization = Localization::load(&vfs, Some("zh-TW"), None).unwrap();
    let code = compile_story_bytecode("hi.hks", "var name = \"爱丽丝\"\nsay(\"爱丽丝\", \"你好，#env.name\")\nname = \"鲍勃\"\n").unwrap();
    let mut runtime = StoryRuntime::new(code).unwrap();
    let (speaker, original) = loop {
        if let Some(StoryRuntimeEvent::Effect(StoryEffect::Say { speaker, text, .. })) = runtime.step().unwrap() { break (speaker, text) };
    };
    let plain = |markup: &str| hiraku_text::parse(markup).unwrap().text;
    assert_eq!((speaker.as_str(), plain(&original).as_str()), ("爱丽丝", "你好，爱丽丝"), "replay journals and saves see one language");

    let mut history = crate::scene::DialogueHistoryState::default();
    history.localization = localization.clone();
    history.pending_sources.extend(runtime.take_text_records());
    let (shown_speaker, text) = (history.present(&speaker), history.present(&original));
    assert_eq!((shown_speaker.as_str(), plain(&text).as_str()), ("愛麗絲", "妳好，爱丽丝！"));
    history.push_presented(crate::state::DialogueSnapshot { speaker: shown_speaker, text: text.clone(), ..Default::default() }, &original, &speaker);
    localization.switch(&vfs, "zh-CN").unwrap();
    let (previous, rerendered) = history.rerender(&localization).unwrap();
    assert_eq!((previous, plain(&rerendered)), (text, "你好，爱丽丝".into()),
        "the value captured when the line ran, not the later assignment");
    assert_eq!((history.entries[0].text.as_str(), history.entries[0].speaker.as_str()), (rerendered.as_str(), "爱丽丝"));
}

#[test]
fn ui_reads_and_assigns_the_language_property_and_translates_ui_text() {
    use crate::{script::ui::{UiContext, evaluate_ui_component_named_with_args, evaluate_ui_callback_with_args}, ui::{ScreenNode, UiCallback, UiEffect, UiModels}};
    let (_directory, vfs) = project(Some("id,original,zh-TW\nstart,开始,開始\nslot,存档 #env.number,存檔 #env.number\n"));
    let mut models = UiModels::default();
    models.set_localization(Localization::load(&vfs, Some("zh-TW"), None).unwrap());
    let mut context = UiContext::default();
    context.update_models(&models);
    let screen = evaluate_ui_component_named_with_args("memory://lang.hks", r##"        global var number = 19
        fn slot(label: TextTemplate) -> UiNode { text(label) }
        canvas { column {
            text("#id[start]开始")
            text(localization.lang)
            slot("#id[slot]存档 #env.number")
            button { text(item(localization.languages(), 1).name) }.onClick { localization.lang = "zh-CN" }
        } }"##,
        context, &Default::default(), &Default::default(), &[crate::state::StoredValue::Map(Default::default())]).unwrap();
    let mut texts = Vec::new();
    let mut reactive_slot = None;
    let mut callback = None;
    fn visit<'a>(
        nodes: &'a [ScreenNode],
        texts: &mut Vec<&'a str>,
        reactive_slot: &mut Option<&'a crate::ui::PropertyComputation>,
        callback: &mut Option<&'a UiCallback>,
    ) {
        for node in nodes {
            match node {
                ScreenNode::Text(text) => {
                    texts.push(text.text.as_str());
                    if texts.len() == 3 {
                        *reactive_slot = text.reactive_text.as_ref();
                    }
                }
                ScreenNode::Button(button) => { *callback = button.on_click.as_ref(); visit(&button.children, texts, reactive_slot, callback) }
                ScreenNode::Column(column) | ScreenNode::Row(column) => visit(&column.children, texts, reactive_slot, callback),
                _ => {}
            }
        }
    }
    visit(&screen.children, &mut texts, &mut reactive_slot, &mut callback);
    let plain = |markup: &str| hiraku_text::parse(markup).unwrap().text;
    assert_eq!(texts[0], "開始");
    assert_eq!(texts[1], "zh-TW");
    assert_eq!(plain(texts[2]), "存檔 19");
    assert_eq!(texts[3], "繁體中文");
    let (effects, _) = evaluate_ui_callback_with_args(callback.unwrap(), &Default::default(), &models, vec![]).unwrap();
    assert_eq!(effects, [UiEffect::SetPreference(crate::storage::PreferenceChange::Language("zh-CN".into()))]);

    let mut app = App::new();
    app.insert_resource(models);
    app.add_systems(Update, crate::scene::screen_ui::update_ui_reactive_bindings);
    let entity = app.world_mut().spawn((
        Text::new(String::new()),
        crate::ui::UiReactiveTextBinding {
            expression: reactive_slot.expect("reactive template text").clone(),
            rendered_revision: u64::MAX,
        },
    )).id();
    app.update();
    assert_eq!(plain(&app.world().get::<Text>(entity).unwrap().0), "存檔 19");
    app.world_mut().resource_mut::<UiModels>()
        .set_localization(Localization::load(&vfs, Some("zh-CN"), None).unwrap());
    app.update();
    assert_eq!(plain(&app.world().get::<Text>(entity).unwrap().0), "存档 19");
}

#[test]
fn secondary_language_renders_each_history_entry_from_its_frozen_records() {
    use crate::script::{capabilities::StoryEffect, story::{StoryRuntime, StoryRuntimeEvent, compile_story_bytecode}};
    let (_directory, vfs) = project(Some("id,original,zh-TW\na,一，#env.n,壹，#env.n\n"));
    let mut localization = Localization::load(&vfs, None, Some("zh-TW")).unwrap();
    let code = compile_story_bytecode("a.hks", "let n = 7\nsay(\"A\", \"#id[a]一，#env.n\")\n").unwrap();
    let mut runtime = StoryRuntime::new(code).unwrap();
    let text = loop {
        if let Some(StoryRuntimeEvent::Effect(StoryEffect::Say { text, .. })) = runtime.step().unwrap() { break text };
    };
    let mut history = crate::scene::DialogueHistoryState::default();
    history.pending_sources.extend(runtime.take_text_records());
    history.push(crate::state::DialogueSnapshot { speaker: "A".into(), text, ..Default::default() });
    let plain = |markup: &str| hiraku_text::parse(markup).unwrap().text;
    assert_eq!(plain(&history.entries[0].text), "一，7", "the active language stays the original");
    assert_eq!(plain(&history.secondary_text(0, &localization)), "壹，7");
    localization.switch_secondary(&vfs, None).unwrap();
    assert_eq!(history.secondary_text(0, &localization), "");
}

#[test]
fn project_localization_combines_story_and_ui_deduplicates_by_id_and_strips_id_directives() {
    let (dir, _vfs) = project(None);
    std::fs::write(
        dir.0.join("startup.hks"),
        r##"
            say("爱丽丝", "你好")
            say("爱丽丝", "你好")
            say("爱丽丝", "#id[pinned.greeting]欢迎光临")
            say("爱丽丝", '#id("legacy.compat")旧语法兼容')
            say("爱丽丝", "#id[shared.ok]确定")
            story.goto(@chapter2)
        "##,
    )
    .unwrap();
    std::fs::write(
        dir.0.join("chapter2.hks"),
        r##"
            say("爱丽丝", "你好")
            narrate("第二章独白")
        "##,
    )
    .unwrap();
    std::fs::create_dir_all(dir.0.join("ui")).unwrap();
    std::fs::write(
        dir.0.join("ui/menu.hks"),
        r##"
            global fn main(close: Fn() -> Unit) -> UiNode {
                canvas {
                    column {
                        text("你好")
                        text("#id[shared.ok]确定")
                        button { text("#id[ui.close]关闭") }.onClick { close() }
                    }
                }
            }
        "##,
    )
    .unwrap();

    let result = crate::project_localization(&dir.0, "settings.hson", "startup.hks")
        .expect("project_localization should succeed");
    assert_eq!(result.original.as_deref(), Some("zh-CN"));
    assert_eq!(result.translations, ["zh-TW", "zh-HK"]);

    let entries: Vec<(Option<&str>, &str)> = result
        .texts
        .iter()
        .map(|text| (text.id.as_deref(), text.source.as_str()))
        .collect();
    let alice_id = hiraku_script::hir::auto_text_id("爱丽丝");
    let hello_id = hiraku_script::hir::auto_text_id("你好");
    let ch2_id = hiraku_script::hir::auto_text_id("第二章独白");
    assert_eq!(alice_id.len(), 16);
    assert_eq!(hello_id.len(), 16);

    // Every source must be clean (no `#id[...]` or `#id(...)` directives).
    for text in &result.texts {
        assert!(!text.source.contains("#id["), "unstripped #id[...] in {:?}", text);
        assert!(!text.source.contains("#id("), "unstripped #id(...) in {:?}", text);
    }

    // Identical texts across multiple story files, positions, and UI share a single entry.
    assert_eq!(entries.iter().filter(|(id, _)| *id == Some(alice_id.as_str())).count(), 1);
    assert_eq!(entries.iter().filter(|(id, _)| *id == Some(hello_id.as_str())).count(), 1);
    assert_eq!(entries.iter().filter(|(id, _)| *id == Some("shared.ok")).count(), 1);

    // Both Story and UI entries are present with clean original text.
    assert!(entries.contains(&(Some(alice_id.as_str()), "爱丽丝")));
    assert!(entries.contains(&(Some(hello_id.as_str()), "你好")));
    assert!(entries.contains(&(Some(ch2_id.as_str()), "第二章独白")));
    assert!(entries.contains(&(Some("pinned.greeting"), "欢迎光临")));
    assert!(entries.contains(&(Some("legacy.compat"), "旧语法兼容")));
    assert!(entries.contains(&(Some("shared.ok"), "确定")));
    assert!(entries.contains(&(Some("ui.close"), "关闭")));
    assert_eq!(entries.len(), 7);
}

#[test]
fn project_localization_rejects_cross_boundary_story_and_ui_id_conflict() {
    let (dir, _vfs) = project(None);
    std::fs::write(
        dir.0.join("startup.hks"),
        "say(\"A\", \"#id[shared.btn]确认\")\n",
    )
    .unwrap();
    std::fs::create_dir_all(dir.0.join("ui")).unwrap();
    std::fs::write(
        dir.0.join("ui/dialog.hks"),
        r##"
            global fn main(close: Fn() -> Unit) -> UiNode {
                canvas { button { text("#id[shared.btn]确定") }.onClick { close() } }
            }
        "##,
    )
    .unwrap();

    let error = crate::project_localization(&dir.0, "settings.hson", "startup.hks")
        .expect_err("conflicting #id[shared.btn] across Story and UI must fail");
    assert!(error.contains("shared.btn"), "expected conflicting id in error: {error}");
    assert!(error.contains("确认") && error.contains("确定"), "expected both sources in error: {error}");
}

#[test]
fn project_localization_rejects_cross_module_story_id_conflict() {
    let (dir, _vfs) = project(None);
    std::fs::write(
        dir.0.join("startup.hks"),
        "narrate(\"#id[dup.key]第一句\")\nstory.goto(@second)\n",
    )
    .unwrap();
    std::fs::write(
        dir.0.join("second.hks"),
        "narrate(\"#id[dup.key]第二句\")\n",
    )
    .unwrap();

    let error = crate::project_localization(&dir.0, "settings.hson", "startup.hks")
        .expect_err("conflicting #id[dup.key] across Story modules must fail");
    assert!(error.contains("dup.key"), "expected conflicting id in error: {error}");
}

#[test]
fn colon_dialogue_collects_and_translates_string_literal_speakers_and_explicit_ids() {
    use crate::script::{
        capabilities::StoryEffect,
        story::{StoryRuntime, StoryRuntimeEvent, compile_story_bytecode},
    };
    let speaker_id = hiraku_script::hir::auto_text_id("Speaker");
    let hello_id = hiraku_script::hir::auto_text_id("Hello");
    let narration_id = hiraku_script::hir::auto_text_id("Narration");
    let var_line_id = hiraku_script::hir::auto_text_id("FromVar");
    let interp_line_id = hiraku_script::hir::auto_text_id("FromInterp");
    let csv = format!(
        "id,original,zh-TW\n\
         {speaker_id},Speaker,說話者\n\
         sp_alt,Speaker,神秘人\n\
         {hello_id},Hello,你好\n\
         {narration_id},Narration,旁白\n\
         {var_line_id},FromVar,變數台詞\n\
         {interp_line_id},FromInterp,插值台詞\n"
    );
    let script = r##"
"Speaker": "Hello"
"Speaker#id[sp_alt]": "Hello"
"": "Narration"
let dynamic: String = "Bob"
dynamic: "FromVar"
"${dynamic}": "FromInterp"
"##;
    let (dir, vfs) = project(Some(&csv));
    std::fs::write(dir.0.join("startup.hks"), script).unwrap();

    // 1. project_localization collects both speaker literals and dialogue literals (and skips "" / runtime Strings).
    let extracted = crate::project_localization(&dir.0, "settings.hson", "startup.hks")
        .expect("project_localization should succeed");
    let entries: Vec<(Option<&str>, &str)> = extracted
        .texts
        .iter()
        .map(|text| (text.id.as_deref(), text.source.as_str()))
        .collect();
    assert!(entries.contains(&(Some(speaker_id.as_str()), "Speaker")));
    assert!(entries.contains(&(Some("sp_alt"), "Speaker")));
    assert!(entries.contains(&(Some(hello_id.as_str()), "Hello")));
    assert!(entries.contains(&(Some(narration_id.as_str()), "Narration")));
    assert!(entries.contains(&(Some(var_line_id.as_str()), "FromVar")));
    assert!(entries.contains(&(Some(interp_line_id.as_str()), "FromInterp")));
    assert_eq!(entries.len(), 6, "unexpected entries: {entries:?}");

    // 2. Runtime strips #id[sp_alt], preserves empty speaker "", and translates both speakers and text.
    let localization = Localization::load(&vfs, Some("zh-TW"), None).unwrap();
    let code = compile_story_bytecode("startup.hks", script).unwrap();
    let mut runtime = StoryRuntime::new(code).unwrap();
    let mut history = crate::scene::DialogueHistoryState::default();
    history.localization = localization;

    let mut observed = Vec::new();
    loop {
        let event = runtime.step().unwrap();
        history.pending_sources.extend(runtime.take_text_records());
        match event {
            Some(StoryRuntimeEvent::Effect(StoryEffect::Say { speaker, text, .. })) => {
                let shown_speaker = history.present(&speaker);
                let shown_text = history.present(&text);
                observed.push((speaker, text, shown_speaker, shown_text));
            }
            Some(StoryRuntimeEvent::Wait(_)) => {
                runtime.resume(hiraku_script::Value::Unit).unwrap();
            }
            Some(StoryRuntimeEvent::Completed(_)) => break,
            _ => {}
        }
    }
    assert_eq!(
        observed,
        [
            ("Speaker".into(), "Hello".into(), "說話者".into(), "你好".into()),
            ("Speaker".into(), "Hello".into(), "神秘人".into(), "你好".into()),
            ("".into(), "Narration".into(), "".into(), "旁白".into()),
            ("Bob".into(), "FromVar".into(), "Bob".into(), "變數台詞".into()),
            ("Bob".into(), "FromInterp".into(), "Bob".into(), "插值台詞".into()),
        ]
    );
}

#[test]
fn system_locale_normalization_handles_apple_posix_and_bcp47_tags() {
    let cases = [
        ("zh-Hans-CN", "zh-CN"),
        ("zh_Hans_CN", "zh-CN"),
        ("zh-Hans-SG", "zh-SG"),
        ("zh-Hans", "zh-CN"),
        ("zh-Hans-US", "zh-CN"),
        ("zh-Hant-TW", "zh-TW"),
        ("zh-Hant-HK", "zh-HK"),
        ("zh-Hant-MO", "zh-MO"),
        ("zh-Hant", "zh-TW"),
        ("zh-Hant-US", "zh-TW"),
        ("zh_CN.UTF-8", "zh-CN"),
        ("zh_TW.UTF-8", "zh-TW"),
        ("ja_JP.UTF-8", "ja-JP"),
        ("ja-JP", "ja-JP"),
        ("en_US@euro", "en-US"),
        ("en-US", "en-US"),
        ("en-gb", "en-GB"),
        ("ko_KR", "ko-KR"),
        ("fr", "fr"),
        ("", "en"),
        ("   ", "en"),
        ("C", "en"),
        ("C.UTF-8", "en"),
        ("POSIX", "en"),
    ];
    for (raw, expected) in cases {
        assert_eq!(
            normalize_system_locale(raw),
            expected,
            "normalize_system_locale({raw:?})"
        );
    }

    let detected = system_locale();
    assert!(!detected.is_empty());
    assert!(!detected.contains('_'), "system_locale should normalize `_` to `-`: {detected}");
}

#[test]
fn story_vm_reads_system_locale_and_reads_writes_localization_lang() {
    use crate::script::{
        capabilities::StoryEffect,
        story::{StoryRuntime, StoryRuntimeEvent, compile_story_bytecode},
    };
    let (_directory, vfs) = project(Some("id,original,zh-TW,zh-HK\nhi,你好,妳好,你好呀\n"));
    let localization = Localization::load(&vfs, Some("zh-CN"), None).unwrap();

    let script = r#"
let loc: String = system.locale
let before: String = localization.lang
let langs = localization.languages()
let hasPrefix: Bool = "zh-Hant-TW".startsWith("zh-Hant")
if loc != "" && before == "zh-CN" && hasPrefix {
    localization.lang = "zh-TW"
    localization.secondary = "zh-HK"
}
let after: String = localization.lang
let sec: String? = localization.secondary
log(before + "|" + after + "|" + (sec ?: "none") + "|" + loc)
"#;
    let code = compile_story_bytecode("locale_test.hks", script).unwrap();
    let mut runtime = StoryRuntime::new(code).unwrap();
    runtime.set_localization(localization);

    let mut effects = Vec::new();
    loop {
        match runtime.step().unwrap() {
            Some(StoryRuntimeEvent::Effect(effect)) => effects.push(effect),
            Some(StoryRuntimeEvent::Completed(_)) => break,
            other => panic!("unexpected story event: {other:?}"),
        }
    }

    assert_eq!(
        effects[0],
        StoryEffect::SetPreference(crate::storage::PreferenceChange::Language("zh-TW".into()))
    );
    assert_eq!(
        effects[1],
        StoryEffect::SetPreference(crate::storage::PreferenceChange::SecondaryLanguage(Some("zh-HK".into())))
    );
    let expected_log = format!("zh-CN|zh-TW|zh-HK|{}", system_locale());
    assert_eq!(effects[2], StoryEffect::Log(expected_log));

    // Undeclared language assignment in Story VM must fail cleanly.
    let bad_code = compile_story_bytecode("bad_lang.hks", "localization.lang = \"fr\"\n").unwrap();
    let mut bad_runtime = StoryRuntime::new(bad_code).unwrap();
    bad_runtime.set_localization(Localization::load(&vfs, Some("zh-CN"), None).unwrap());
    let err = bad_runtime.step().unwrap_err().to_string();
    assert!(
        err.contains("not declared in settings.hson"),
        "expected undeclared language error, got: {err}"
    );
}

#[test]
fn ui_vm_reads_system_locale_and_authoring_manifests_expose_locale_and_localization_apis() {
    use crate::{
        script::ui::{UiContext, evaluate_ui_component_named_with_args},
        ui::{ScreenNode, UiModels},
    };
    let (_directory, vfs) = project(Some("id,original,zh-TW\nhi,你好,妳好\n"));
    let mut models = UiModels::default();
    models.set_localization(Localization::load(&vfs, Some("zh-CN"), None).unwrap());
    let mut context = UiContext::default();
    context.update_models(&models);
    let screen = evaluate_ui_component_named_with_args(
        "memory://sys_locale.hks",
        r#"fn checkPrefix() -> String {
            if "ja-JP".startsWith("ja") { return "ok" }
            "no"
        }
        canvas { column {
            text(system.locale)
            text(checkPrefix())
        } }"#,
        context,
        &Default::default(),
        &Default::default(),
        &[crate::state::StoredValue::Map(Default::default())],
    )
    .unwrap();
    let mut texts = Vec::new();
    for node in &screen.children {
        if let ScreenNode::Column(col) = node {
            for child in &col.children {
                if let ScreenNode::Text(t) = child {
                    texts.push(t.text.as_str());
                }
            }
        }
    }
    assert_eq!(texts, [system_locale().as_str(), "ok"]);

    for is_ui in [false, true] {
        let api = crate::authoring::script_api(is_ui);
        assert!(api.manifest.resolve("system::get#locale").is_some());
        assert!(api.manifest.resolve("localization::get#lang").is_some());
        assert!(api.manifest.resolve("localization::set#lang").is_some());
        assert!(api.manifest.resolve_selector("localization", "languages").is_some());
        assert!(api.manifest.resolve("startsWith").is_some());
    }
}

#[test]
fn system_locale_resolves_cleanly_even_when_project_has_a_system_module() {
    let (dir, _vfs) = project(None);
    std::fs::write(
        dir.0.join("startup.hks"),
        r#"
let loc: String = system.locale
if loc.startsWith("zh-TW") {
    localization.lang = "zh-TW"
} else {
    localization.lang = "zh-CN"
}
story.goto(@system)
"#,
    )
    .unwrap();
    std::fs::write(dir.0.join("system.hks"), "log(\"system module\")\n").unwrap();

    crate::validate_story_project(&dir.0, "settings.hson", "startup.hks")
        .expect("system.locale must not conflict with a project system.hks module");
}
