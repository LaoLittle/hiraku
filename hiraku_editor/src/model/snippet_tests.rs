use super::command_list::{parse_command_list, render_command_replacement};
use super::NewCommandPreset;
use hiraku_script::ScriptSource;

const MODULES: &[(&str, &str)] = &[
    ("route.hks", "\"Route\""),
    ("ui/dialogue.hks", "global fn view() -> UiNode { box { spacer() } }"),
    ("ui/title.hks", "@:context(modal: Modal<Unit, String>)\nglobal fn view() -> UiNode { box { spacer() } }"),
    ("ui/hud.hks", "global fn view(props: Unit) -> UiNode { box { spacer() } }"),
];

fn before(preset: NewCommandPreset) -> &'static str {
    match preset {
        NewCommandPreset::If | NewCommandPreset::While | NewCommandPreset::Assign => "var flag = false\n",
        NewCommandPreset::AwaitTask => "let task_1 = delay().time(1ms)\n",
        NewCommandPreset::ProjectFnCall => "fn helper() {}\n",
        NewCommandPreset::ContinueDialogue => "\"Speaker\": \"First line.\"\n",
        _ => "",
    }
}

pub(crate) fn check_story(path: &str, source: &str) -> Vec<hiraku_script::Diagnostic> {
    let sources = std::iter::once((path, source))
        .chain(MODULES.iter().copied())
        .map(|(path, source)| ScriptSource {
            path: path.into(),
            namespace: None,
            source: source.into(),
        })
        .collect();
    hiraku_engine::authoring::check_story_sources(sources)
}

#[test]
fn compile_and_round_trip_every_story_preset() {
    let mut errors = Vec::new();
    for preset in NewCommandPreset::ALL {
        let snippet = preset.snippet();
        let (items, err) = parse_command_list(snippet);
        assert!(err.is_none(), "{preset:?}: {err:?}");
        let item = &items[0];
        let rendered = render_command_replacement(snippet, item, &item.fields).unwrap();
        for raw_statement in [snippet, &rendered] {
            // Freshly inserted `story.goto("")` / `story.call("")` act as intentional
            // unconnected node-graph ports until wired to a target module.
            let statement = match preset {
                NewCommandPreset::Navigate => raw_statement.replace("story.goto(\"\")", "story.goto(@root.route)"),
                NewCommandPreset::Call => raw_statement.replace("story.call(\"\")", "story.call(@root.route)"),
                _ => raw_statement.to_string(),
            };
            let source = format!("{}{statement}\n", before(preset));
            let diags = check_story("startup.hks", &source);
            if !diags.is_empty() {
                errors.push(format!("{preset:?}: {source}\n{diags:?}"));
            }
            if snippet == rendered {
                break;
            }
        }
    }
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

#[test]
fn compile_texture_and_character_preview_snippets() {
    use crate::ui::character_preview::{
        HksChainOptions, HksPlacementPreset, HksScalePreset,
        format_character_hks_chain_with_motion, format_texture_hks_snippet,
    };

    for tex_id in [
        "bg/courtyard",
        "cg/ending_01",
        "plain_sky",
        "bg/special_${id}",
    ] {
        let snippet = format_texture_hks_snippet(tex_id);
        let diags = check_story("startup.hks", &format!("{snippet}\n"));
        assert!(diags.is_empty(), "texture snippet `{snippet}` failed: {diags:?}");
    }

    for placement in [
        HksPlacementPreset::None,
        HksPlacementPreset::Left,
        HksPlacementPreset::Center,
        HksPlacementPreset::Right,
    ] {
        for scale in [
            HksScalePreset::None,
            HksScalePreset::S045,
            HksScalePreset::S060,
            HksScalePreset::S075,
            HksScalePreset::S100,
        ] {
            for include_show in [false, true] {
                let opts = HksChainOptions {
                    placement,
                    scale,
                    include_show,
                };
                let direct = format_character_hks_chain_with_motion(
                    "hero",
                    None,
                    &["smile".into()],
                    Some("idle"),
                    opts,
                );
                let diags = check_story("startup.hks", &format!("{direct}\n"));
                assert!(diags.is_empty(), "char snippet `{direct}` failed: {diags:?}");

                let bound = format_character_hks_chain_with_motion(
                    "hero",
                    Some("hero_var"),
                    &[],
                    None,
                    opts,
                );
                let bound_src = format!("let hero_var = char(\"hero\")\n{bound}\n");
                let diags = check_story("startup.hks", &bound_src);
                assert!(diags.is_empty(), "bound char snippet `{bound}` failed: {diags:?}");
            }
        }
    }
}
