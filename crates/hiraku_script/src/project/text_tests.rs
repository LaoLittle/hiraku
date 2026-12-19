use super::*;
use crate::native::NativeRegistry;
use crate::runtime::TemplateValue;
use crate::{NativeEffect, TextTemplate, TranslatableTextCollector, Value};

fn source(path: &str, source: &str) -> ScriptSource {
    ScriptSource {
        path: path.into(),
        source: source.into(),
        namespace: None,
    }
}

fn registry() -> NativeRegistry<Vec<TemplateValue>> {
    let mut registry = NativeRegistry::new();
    registry
        .register_fn(
            "narrate",
            NativeEffect::Effect,
            |output: &mut Vec<TemplateValue>, text: TextTemplate| {
                output.push(text.0);
                Ok(())
            },
        )
        .expect("narrate");
    registry
}

fn run(project: CompiledProject, path: &str, registry: &NativeRegistry<Vec<TemplateValue>>) -> Vec<TemplateValue> {
    let mut vm = crate::LinkedVm::new(project.program, project.paths[path]).expect("VM");
    let mut output = Vec::new();
    loop {
        match vm.step().expect("step") {
            Some(crate::LinkedVmEvent::Call(call)) => {
                let value = registry.call(&mut output, &call).expect("native call");
                vm.resume(value).expect("resume");
            }
            Some(crate::LinkedVmEvent::Completed(_)) => return output,
            _ => {}
        }
    }
}

fn errors(sources: Vec<ScriptSource>, require_ids: bool) -> Vec<String> {
    let mut policy = ProjectLinkPolicy::default();
    policy.require_text_ids(require_ids);
    compile_project_with_policy(sources, &registry().manifest(), &policy)
        .expect_err("text is rejected")
        .into_iter()
        .map(|error| error.error.message)
        .collect()
}

#[test]
fn auto_content_hash_and_explicit_ids_reach_native_with_only_referenced_env_values() {
    let registry = registry();
    let story = r##"global var player = .{ name: "Alice", level: 3 }
let unrelated = "secret"
narrate("#env.player.name, level #env.player.level")
narrate("same")
narrate("same")
narrate("same#id[same.alt]")
narrate("#id[intro.001]#env.player.name, level #env.player.level")
narrate('#id("legacy.001")compat')
"##;
    let other = "narrate(\"same\")\n";
    let mut texts = TranslatableTextCollector::default();
    let project = compile_project_with_hir_pass(
        vec![source("story.hks", story), source("other.hks", other)],
        &registry.manifest(),
        &mut texts,
    )
    .expect("compiles");
    let expected_auto_env = crate::hir::auto_text_id("#env.player.name, level #env.player.level");
    let expected_same = crate::hir::auto_text_id("same");
    assert_eq!(expected_auto_env.len(), 16);
    assert!(expected_auto_env.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
    assert_eq!(expected_same.len(), 16);
    assert!(expected_same.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
    assert_eq!(expected_same, &blake3::hash(b"hiraku-text-v2\0same").to_hex()[..16]);
    assert_ne!(expected_auto_env, expected_same);
    let output = run(project, "story.hks", &registry);
    let captures = BTreeMap::from([
        ("player.level".to_owned(), Value::Int(3)),
        ("player.name".to_owned(), Value::String("Alice".into())),
    ]);
    assert_eq!(
        output,
        [
            TemplateValue {
                source: "#env.player.name, level #env.player.level".into(),
                captures: captures.clone().into(),
                id: Some(expected_auto_env.clone()),
            },
            TemplateValue {
                source: "same".into(),
                captures: BTreeMap::new().into(),
                id: Some(expected_same.clone()),
            },
            TemplateValue {
                source: "same".into(),
                captures: BTreeMap::new().into(),
                id: Some(expected_same.clone()),
            },
            TemplateValue {
                source: "same".into(),
                captures: BTreeMap::new().into(),
                id: Some("same.alt".into()),
            },
            TemplateValue {
                source: "#env.player.name, level #env.player.level".into(),
                captures: captures.into(),
                id: Some("intro.001".into()),
            },
            TemplateValue {
                source: "compat".into(),
                captures: BTreeMap::new().into(),
                id: Some("legacy.001".into()),
            },
        ]
    );
    let collected = &texts.modules["story.hks"];
    assert_eq!(collected.len(), 6);
    assert_eq!(collected[0].id.as_deref(), Some(expected_auto_env.as_str()));
    assert_eq!(collected[0].env_paths, ["player.name", "player.level"]);
    assert_eq!(collected[1].id.as_deref(), Some(expected_same.as_str()));
    assert_eq!(collected[2].id.as_deref(), Some(expected_same.as_str()));
    assert_eq!(collected[3].id.as_deref(), Some("same.alt"));
    assert_eq!(collected[3].source, "same");
    assert_eq!(collected[4].id.as_deref(), Some("intro.001"));
    assert_eq!(collected[4].source, "#env.player.name, level #env.player.level");
    assert_eq!(collected[5].id.as_deref(), Some("legacy.001"));
    assert_eq!(collected[5].source, "compat");

    // Cross-file identical text reuses the exact same 16-hex content ID.
    let other_collected = &texts.modules["other.hks"];
    assert_eq!(other_collected.len(), 1);
    assert_eq!(other_collected[0].id.as_deref(), Some(expected_same.as_str()));
    assert_eq!(other_collected[0].source, "same");
}

#[test]
fn env_paths_must_name_visible_scalar_fields() {
    let prelude = "global var player = .{ name: \"Alice\", tags: [\"a\"] }\n";
    for (body, expected) in [
        ("narrate(\"#env.missing\")", "unknown identifier `missing`"),
        ("narrate(\"#env.player.age\")", "age"),
        ("narrate(\"#env.player\")", "text can show only"),
        ("narrate(\"#env.player.tags\")", "text can show only"),
        ("narrate(\"#env.player.name.len()\")", "invalid rich text"),
    ] {
        let errors = errors(vec![source("story.hks", &format!("{prelude}{body}"))], false);
        assert!(errors.iter().any(|error| error.contains(expected)), "{body}: {errors:?}");
    }
}

#[test]
fn interpolated_literals_are_strings_and_legacy_at_id_is_rejected() {
    let registry = registry();
    let project = compile_project(
        vec![source("story.hks", "let n = 1\nnarrate(\"count ${n}\")")],
        &registry.manifest(),
    )
    .expect("interpolated text compiles");
    assert_eq!(run(project, "story.hks", &registry), [TemplateValue::from("count 1")]);
    for (body, expected) in [
        ("narrate(@id(\"count.1\") \"hello\")", "`#id[key]`"),
        ("narrate(\"#id[]hello\")", "must not be empty"),
        ("narrate(\"#id(\\\"\\\")hello\")", "must not be empty"),
        ("narrate(\"#id(1)hello\")", "#id[key]"),
        ("narrate(\"#id[bad key]hello\")", "invalid rich text"),
    ] {
        let errors = errors(vec![source("story.hks", body)], false);
        assert!(errors.iter().any(|error| error.contains(expected)), "{body}: {errors:?}");
    }
}

#[test]
fn required_ids_auto_hash_plain_text_and_reject_interpolated_text() {
    let errors = errors(vec![source("story.hks", "let n = 1\nnarrate(\"count ${n}\")")], true);
    assert!(errors.iter().any(|error| error.contains("read values with `#env.path`")), "{errors:?}");
    let mut policy = ProjectLinkPolicy::default();
    policy.require_text_ids(true);
    compile_project_with_policy(
        vec![source("story.hks", "narrate(\"hello\")\n\"narration\"")],
        &registry().manifest(),
        &policy,
    )
    .expect("plain text auto-hashes and compiles");
}

#[test]
fn an_id_repeats_only_the_same_text_within_and_across_modules() {
    let errors_within = errors(
        vec![source("a.hks", "narrate('#id[dup]one')\nnarrate('#id[dup]two')")],
        false,
    );
    assert!(errors_within.iter().any(|error| error.contains("text id `dup` already marks different text")), "{errors_within:?}");
    let errors_across = errors(
        vec![
            source("a.hks", "narrate('#id[dup]one')"),
            source("b.hks", "narrate('#id[dup]two')"),
        ],
        false,
    );
    assert!(errors_across.iter().any(|error| error.contains("already marks different text in `a.hks`")), "{errors_across:?}");
    compile_project_with_policy(
        vec![
            source("a.hks", "narrate('#id[name]Alice')\nnarrate('#id[name]Alice')"),
            source("b.hks", "narrate('#id[name]Alice')"),
        ],
        &registry().manifest(),
        &ProjectLinkPolicy::default(),
    )
    .expect("one text may be marked wherever it appears");
}

#[test]
fn colon_operator_lowers_string_literal_speakers_as_text_template() {
    let mut registry = NativeRegistry::<Vec<(TemplateValue, TemplateValue)>>::new();
    registry
        .register_fn(
            "say",
            NativeEffect::Effect,
            |output: &mut Vec<(TemplateValue, TemplateValue)>,
             speaker: TextTemplate,
             text: TextTemplate| {
                output.push((speaker.0, text.0));
                Ok(())
            },
        )
        .expect("say");

    let prelude = r##"
extend TextTemplate: Colon<TextTemplate> {
    type Output = Unit
    global fn colon(self, text: TextTemplate) { say(self, text) }
}
extend String: Colon<TextTemplate> {
    type Output = Unit
    global fn colon(self, text: TextTemplate) { say(self, text) }
}
"##;
    let story = r##"
"Speaker": "Hello"
'Single': 'Quote'
"""Triple""": """Quoted"""
"Speaker#id[sp_alt]": "Hello"
"": "Narration"
let dyn_speaker: String = "Bob"
dyn_speaker: "VarLine"
"${dyn_speaker}": "InterpLine"
if true { "A" } else { "B" }: "line"
if false { "C" } else if true { "D" } else { "E" }: if false { "F" } else { "G" }
"##;

    // Test both cross-module (external_methods, like engine stdlib) and same-module (local methods).
    for (sources, entry_path) in [
        (
            vec![
                source("embedded://test/dialogue.hks", prelude),
                source("story.hks", story),
            ],
            "story.hks",
        ),
        (
            vec![source("story.hks", &format!("{prelude}\n{story}"))],
            "story.hks",
        ),
    ] {
        let mut texts = TranslatableTextCollector::default();
        let mut policy = ProjectLinkPolicy::default();
        policy.require_text_ids(true);
        let project = compile_project_impl(
            sources,
            &registry.manifest(),
            Some(&mut texts),
            Some(&policy),
        )
        .expect("colon speaker templates compile");

        let mut vm = crate::LinkedVm::new(project.program, project.paths[entry_path]).expect("VM");
        let mut output = Vec::new();
        loop {
            match vm.step().expect("step") {
                Some(crate::LinkedVmEvent::Call(call)) => {
                    let value = registry.call(&mut output, &call).expect("native call");
                    vm.resume(value).expect("resume");
                }
                Some(crate::LinkedVmEvent::Completed(_)) => break,
                _ => {}
            }
        }

        let id = |s: &str| Some(crate::hir::auto_text_id(s));
        let tpl = |s: &str, key: Option<String>| TemplateValue {
            source: s.into(),
            captures: BTreeMap::new().into(),
            id: key,
        };
        assert_eq!(
            output,
            [
                (tpl("Speaker", id("Speaker")), tpl("Hello", id("Hello"))),
                (tpl("Single", id("Single")), tpl("Quote", id("Quote"))),
                (tpl("Triple", id("Triple")), tpl("Quoted", id("Quoted"))),
                (tpl("Speaker", Some("sp_alt".into())), tpl("Hello", id("Hello"))),
                (tpl("", None), tpl("Narration", id("Narration"))),
                (tpl("Bob", None), tpl("VarLine", id("VarLine"))),
                (tpl("Bob", None), tpl("InterpLine", id("InterpLine"))),
                (tpl("A", id("A")), tpl("line", id("line"))),
                (tpl("D", id("D")), tpl("G", id("G"))),
            ]
        );

        let collected: Vec<(Option<&str>, &str)> = texts.modules[entry_path]
            .iter()
            .map(|text| (text.id.as_deref(), text.source.as_str()))
            .collect();
        let speaker_id = crate::hir::auto_text_id("Speaker");
        let hello_id = crate::hir::auto_text_id("Hello");
        let single_id = crate::hir::auto_text_id("Single");
        let quote_id = crate::hir::auto_text_id("Quote");
        let triple_id = crate::hir::auto_text_id("Triple");
        let quoted_id = crate::hir::auto_text_id("Quoted");
        let narration_id = crate::hir::auto_text_id("Narration");
        let var_line_id = crate::hir::auto_text_id("VarLine");
        let interp_line_id = crate::hir::auto_text_id("InterpLine");
        let branch_ids = ["A", "B", "line", "C", "D", "E", "F", "G"].map(crate::hir::auto_text_id);
        assert_eq!(
            collected,
            [
                (Some(speaker_id.as_str()), "Speaker"),
                (Some(hello_id.as_str()), "Hello"),
                (Some(single_id.as_str()), "Single"),
                (Some(quote_id.as_str()), "Quote"),
                (Some(triple_id.as_str()), "Triple"),
                (Some(quoted_id.as_str()), "Quoted"),
                (Some("sp_alt"), "Speaker"),
                (Some(hello_id.as_str()), "Hello"),
                (Some(narration_id.as_str()), "Narration"),
                (Some(var_line_id.as_str()), "VarLine"),
                (Some(interp_line_id.as_str()), "InterpLine"),
                (Some(branch_ids[0].as_str()), "A"),
                (Some(branch_ids[1].as_str()), "B"),
                (Some(branch_ids[2].as_str()), "line"),
                (Some(branch_ids[3].as_str()), "C"),
                (Some(branch_ids[4].as_str()), "D"),
                (Some(branch_ids[5].as_str()), "E"),
                (Some(branch_ids[6].as_str()), "F"),
                (Some(branch_ids[7].as_str()), "G"),
            ]
        );
    }
}

#[test]
fn dollar_ident_string_interpolation_matches_kotlin_and_respects_escapes_and_text_policy() {
    let source_code = r###"
global var out1: String = ""
global var out2: String = ""
global var out3: String = ""
global var out4: String = ""
global var out5: String = ""
global var out6: String = ""
global var out7: String = ""
global var out8: String = ""
global var out9: String = ""
let name = "Alice"
let count = 5
let 苹果 = 5
out1 = "Hello $name!"
out2 = 'Count: $count'
out3 = """Raw $name ${count + 1}"""
out4 = "一共${count}个苹果"
out5 = "$name.txt"
out6 = "Price $100"
out7 = "Escaped \$name and \${count}"
out8 = "Path \\$name and ${"inner $name"}"
out9 = "一共：$苹果！"
"###;
    let program = crate::parse_program(source_code).expect("parse $ident interpolations");
    let bytecode = crate::compile_with_manifest(
        &program,
        0,
        &crate::BuiltinManifest::new(Vec::<(String, crate::BuiltinId)>::new()),
    )
    .expect("compile $ident interpolations");
    let mut vm = crate::Vm::new(bytecode).expect("vm");
    while !matches!(vm.step().expect("step"), Some(crate::VmEvent::Completed(_))) {}

    let expect_str = |key: &str, expected: &str| {
        assert_eq!(
            vm.global(key),
            Some(crate::Value::String(expected.into())),
            "mismatch for {key}"
        );
    };
    expect_str("out1", "Hello Alice!");
    expect_str("out2", "Count: 5");
    expect_str("out3", "Raw Alice 6");
    expect_str("out4", "一共5个苹果");
    expect_str("out5", "Alice.txt");
    expect_str("out6", "Price $100");
    expect_str("out7", "Escaped $name and ${count}");
    expect_str("out8", "Path \\Alice and inner Alice");
    expect_str("out9", "一共：5！");

    // Eager Unicode identifier scanning matches Kotlin: `"你好$a你好"` scans `a你好`.
    let eager_program = crate::parse_program("let a = 1\nlet s = \"你好$a你好\"")
        .expect("eager $ident parses");
    let eager_err = crate::compile_with_manifest(
        &eager_program,
        0,
        &crate::BuiltinManifest::new(Vec::<(String, crate::BuiltinId)>::new()),
    )
    .expect_err("expected unresolved identifier `a你好`");
    assert!(
        eager_err.iter().any(|err| err.message.contains("a你好")),
        "expected eager identifier `a你好` in error, got: {eager_err:?}"
    );

    // HSON literal mode must NOT desugar `$ident`.
    let hson = crate::hson::parse(r####".{ a: "$name", b: """$count""" }"####).expect("hson");
    let map = hson.as_map().expect("expected map");
    assert_eq!(map.get("a").and_then(|v| v.as_str()), Some("$name"));
    assert_eq!(map.get("b").and_then(|v| v.as_str()), Some("$count"));

    // Translatable text policy rejects `$ident` interpolation just like `${expr}`,
    // while allowing `$100` and escaped `\$name`.
    let errs = errors(vec![source("story.hks", "let n = 1\nnarrate(\"count $n\")")], true);
    assert!(
        errs.iter().any(|e| e.contains("read values with `#env.path`")),
        "expected policy error for $n in TextTemplate: {errs:?}"
    );
    let mut policy = ProjectLinkPolicy::default();
    policy.require_text_ids(true);
    // In Typst rich text (`TextTemplate`), a literal `$` uses Typst's `\$` escape (`\\$` in HKS
    // for `$100`, or `\\\$name` to escape both HKS `$ident` and Typst math `$`).
    compile_project_with_policy(
        vec![source(
            "story.hks",
            "narrate(\"Price \\\\$100\")\nnarrate(\"Literal \\\\\\$name\")",
        )],
        &registry().manifest(),
        &policy,
    )
    .expect("Typst-escaped $100 and \\$name stay valid translatable text");
}

#[test]
fn conditional_interpolation_resolves_imports_and_branch_locals_in_project_scope() {
    let registry = registry();
    let story = r#"
        let .{ label } = @labels
        global let x = "outside"
        fn message(flag: Bool) -> String {
            '${if flag { let x = label(); x } else { x }}'
        }
        narrate(message(true))
        narrate(message(false))
        narrate('${if true { "nested ${label()}" } else { x }}')
        narrate('${if true { /* } ' " */ @labels.label() } // } "
                   else { "unused" }}')
    "#;
    let project = compile_project(
        vec![
            source("story.hks", story),
            source("labels.hks", r#"global fn label() -> String { "inside" }"#),
        ],
        &registry.manifest(),
    ).expect("conditional interpolation resolves the lexical scope");
    let output = run(project, "story.hks", &registry);
    assert_eq!(
        output.iter().map(|text| text.source.as_str()).collect::<Vec<_>>(),
        ["inside", "outside", "nested inside", "inside"],
    );
}
