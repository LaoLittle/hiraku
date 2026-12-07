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
    let speaker_id = hiraku_script::hir::auto_text_id("hi.hks", "爱丽丝", 1);
    let hi_id = hiraku_script::hir::auto_text_id("hi.hks", "你好，#env.name", 1);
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
    let screen = evaluate_ui_component_named_with_args("memory://lang.ui.hks", r#"import ui.widgets.*
        global var number = 19
        fn slot(label: TextTemplate) -> UiNode { text(label) }
        canvas { column {
            text('#id("start")开始')
            text(localization.lang)
            slot('#id("slot")存档 #env.number')
            button { text(item(localization.languages(), 1).name) }.onClick { localization.lang = "zh-CN" }
        } }"#,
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
    let code = compile_story_bytecode("a.hks", "let n = 7\nsay(\"A\", '#id(\"a\")一，#env.n')\n").unwrap();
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
