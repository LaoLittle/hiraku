//! Exercise the shipped layouts, not a pasted copy of their HKS. Sample the
//! *previously mounted* body before allowing structural changes to commit.
use super::*;
use crate::ui::{ScreenNode, TextNode};
use bevy::ecs::system::RunSystemOnce;
use std::path::PathBuf;

fn body(nodes: &[ScreenNode]) -> Option<&TextNode> {
    nodes.iter().find_map(|node| match node {
        ScreenNode::Column(c) | ScreenNode::Row(c) if !c.layout.hidden => body(&c.children),
        ScreenNode::Text(t) if !t.layout.hidden && t.layout.reactive_text_reveal.is_some() => Some(t),
        _ => None,
    })
}

fn check_pages(root: PathBuf, atri: bool) -> Result<(), String> {
    bevy::tasks::IoTaskPool::get_or_init(|| bevy::tasks::TaskPoolBuilder::new().num_threads(2).build());
    let mut world = bevy::prelude::World::new();
    world.insert_resource(crate::RuntimeLaunchConfig { storage_namespace: "hiraku-printer-test".into(), ..Default::default() });
    world.run_system_once(crate::storage::initialize_runtime_storage).map_err(|e| e.to_string())?;
    let vfs = HdpVfs::new_with_config(root, "settings.hson", "startup.hks");
    let textures = crate::texture::load_texture_catalog(&vfs).map_err(|e| e.to_string())?;
    let terms = crate::glossary::load_term_catalog(&vfs).map_err(|e| e.to_string())?;
    let first = if atri { "アトリ" } else { "girl" };
    let second = if atri { "凜々花" } else { "rabbit" };
    let args = [UiPayload::from_stored(&StoredValue::Map(BTreeMap::new()))?];
    let evaluator = ui::UiPropertyEvaluator::default();
    let page = |speaker: &str, text: &str, shown: i64, skip: bool| {
        let mut scene = SceneSnapshot::default();
        scene.printer_visible = true;
        scene.input_mode.fast_forward = skip;
        scene.dialogue = Some(crate::state::DialogueSnapshot { speaker: speaker.into(), text: text.into(), ..Default::default() });
        let StoredValue::Map(mut fields) = crate::scene::initial_dialogue_model(Some(&scene)) else { unreachable!() };
        fields.insert("canAdvance".into(), StoredValue::Bool(true));
        fields.insert("revealedCharacters".into(), StoredValue::Int(shown));
        fields.insert("fullyRevealed".into(), StoredValue::Bool(shown == text.chars().count() as i64));
        StoredValue::Map(fields)
    };
    let layouts = if atri { ["dialogue", "novel", "novel2"] } else { ["dialogue", "dialogue-simple", "dialogue-stream"] };
    for layout in layouts {
        let path = format!("ui/{layout}.ui.hks");
        let panel = if !atri { "ui/adv/screen" } else if layout == "dialogue" { "ui/window/base/base" } else { "ui/novel/base/base" };
        let mut models = UiModels::default();
        models.set("dialogue", page(first, "甲乙丙丁", 1, false));
        models.set("input", crate::input::policy::InputMode::default().model());
        models.set("history", crate::scene::initial_history_model(None));
        models.set_localization(crate::localization::Localization::load(&vfs, atri.then_some("zh-CN"), None)?);
        let mut context = UiContext::default();
        context.update_models(&models);
        let mut screen = ui::evaluate_ui_project_with_args(&vfs, &path, context, &textures, &terms, &args).map_err(|e| format!("{path}: {e}"))?;
        assert!(
            !screen.composition.as_ref().unwrap().document.plan.structural_paths.contains("dialogue.revealedCharacters"),
            "{path}: reveal counter must stay reactive so async speaker updates are not starved"
        );
        let mut completed = 0;
        let mut previous = (first, "甲乙丙丁", 1i64, false);
        for (speaker, text, shown, skip) in [
            (first, "甲乙丙丁", 4, false), // click completes this page
            (second, "赤橙黄绿", 0, false), (second, "赤橙黄绿", 1, false), // natural next-page reveal
            (second, "赤橙黄绿", 4, false), (first, "星月", 2, true), (second, "春夏秋冬", 4, true),
        ] {
            let reveal_only = speaker == previous.0
                && text == previous.1
                && skip == previous.3
                && (shown == text.chars().count() as i64) == (previous.2 == previous.1.chars().count() as i64);
            previous = (speaker, text, shown, skip);
            models.set("dialogue", page(speaker, text, shown, skip));
            if shown == text.chars().count() as i64 {
                completed += 1;
                crate::storage::profile::reading_progress(&path, completed, true).map_err(|e| e.to_string())?;
                models.invalidate_service("profile");
            }
            let leaf = body(&screen.children).ok_or_else(|| format!("{path}: no visible revealed body"))?;
            let text_binding = leaf.reactive_text.as_ref().ok_or("printer body captured its initial page")?;
            let Value::String(source) = evaluator.evaluate(text_binding, &models).map_err(|e| e.to_string())? else { return Err("body did not return text".into()) };
            let Value::Int(count) = evaluator.evaluate(leaf.layout.reactive_text_reveal.as_ref().unwrap(), &models).map_err(|e| e.to_string())? else { return Err("reveal did not return a count".into()) };
            let plain = hiraku_text::parse(&source).map_err(|e| e.to_string())?.text;
            assert_eq!(plain, text, "{path}: stale page during structural preparation");
            assert_eq!(count.min(plain.chars().count() as i64), shown, "{path}: old reveal count");
            let renderer = screen.composition.as_ref().unwrap();
            if reveal_only {
                assert!(!renderer.models_changed(&models), "{path}: mid-page reveal tick invalidated structural composition");
            }
            if renderer.models_changed(&models) {
                assert!(atri, "{path}: page changes must not rebuild static frame/buttons");
                let updated = renderer.with_models(&models);
                screen = updated.render(&updated.globals, &textures, &terms).map_err(|e| e.to_string())?;
            }
            assert!(controls::visible_image(&screen.children, &textures, panel), "{path}: lost printer panel");
            if atri && layout == "dialogue" {
                let name = if speaker == first { "ui/names/cn/5060e685282f6d75" } else { "ui/names/cn/1efbe5d985a755b2" };
                assert!(controls::visible_image(&screen.children, &textures, name), "{path}: old speaker art");
            }
        }
    }
    Ok(())
}

#[test]
#[ignore = "set HIRAKU_ATRI_ASSETS to the imported ATRI assets directory"]
fn atri_printer_pages() -> Result<(), String> {
    crate::playthrough::in_asset_sandbox("HIRAKU_ATRI_ASSETS", "playthrough::interaction::printer_tests::atri_printer_pages", |root| check_pages(root, true))
}

#[test]
#[ignore = "set HIRAKU_MANOSABA_ASSETS to the imported main_hdp_contents directory"]
fn manosaba_printer_pages() -> Result<(), String> {
    crate::playthrough::in_asset_sandbox("HIRAKU_MANOSABA_ASSETS", "playthrough::interaction::printer_tests::manosaba_printer_pages", |root| check_pages(root, false))
}
