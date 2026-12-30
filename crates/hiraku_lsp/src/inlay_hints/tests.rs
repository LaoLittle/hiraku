use hiraku_script::{cst::SyntaxTree, span::Span};

use crate::{
    BuiltinLibraryFile, CompletionKind, CompletionSymbol, DocumentKind, InlayHint,
    InlayHintConfig, InlayHintKind, LanguageService,
};

const TEST_DIALOGUE_STDLIB: &str = r#"
global struct Actor {
    identity: ActorIdentity
    name: String
}
global fn char(name: String) -> Actor { Actor.{ identity: intrinsics.id, name: name } }

extend Actor {
    global fn pose(self, value: String) -> ActorBuilder { intrinsics.pose }
    global fn scale(self, value: Float) -> ActorBuilder { intrinsics.scale }
    global fn time(self, value: Duration) -> ActorBuilder { intrinsics.time }
    global fn focus(self, value: Bool?) -> ActorBuilder { intrinsics.focus }
    global fn tint(
        self,
        red: Int,
        green: Int,
        blue: Int,
        alpha: Int
    ) -> ActorBuilder { intrinsics.tint }
    global fn colorGrade(
        self,
        red: Int,
        green: Int,
        blue: Int,
        alpha: Int,
        brightness: Float,
        contrast: Float
    ) -> ActorBuilder { intrinsics.cg }
    global fn oscillate(
        self,
        value: Point,
        periodX: Duration,
        periodY: Duration
    ) -> ActorBuilder { intrinsics.osc }
}

global fn say(speaker: TextTemplate, text: TextTemplate) {}
"#;

const TEST_PROFILE_STDLIB: &str = r#"
global fn read<T: Deserialize>(key: String) -> T? { null }
global fn write<T: Serialize>(key: String, value: T) {}
"#;

const TEST_UI_STDLIB: &str = r#"
global fn screen(content: () -> Unit) -> UiNode { intrinsics.screen }
global fn image(path: String) -> UiNode { intrinsics.img }
"#;

fn service_with_builtins() -> LanguageService {
    let mut svc = LanguageService::new();
    svc.set_builtin_sources(vec![
        BuiltinLibraryFile::new("builtin://dialogue.hks", None, TEST_DIALOGUE_STDLIB),
        BuiltinLibraryFile::new(
            "builtin://profile.hks",
            Some("profile".to_string()),
            TEST_PROFILE_STDLIB,
        ),
        BuiltinLibraryFile::new("builtin://ui.hks", None, TEST_UI_STDLIB),
    ]);
    svc.set_host_symbols(vec![
        CompletionSymbol {
            name: "bg".into(),
            detail: "fn bg(path: String) -> BackgroundBuilder".into(),
            kind: CompletionKind::Function,
            documentation: None,
        },
        CompletionSymbol {
            name: "text".into(),
            detail: "fn text(value: TextTemplate) -> UiNode".into(),
            kind: CompletionKind::Function,
            documentation: None,
        },
        CompletionSymbol {
            name: "button".into(),
            detail: "fn button(label: TextTemplate, onClick: () -> Unit) -> UiNode".into(),
            kind: CompletionKind::Function,
            documentation: None,
        },
        CompletionSymbol {
            name: "stage.open".into(),
            detail: "fn stage.open(path: String) -> StageLoadBuilder".into(),
            kind: CompletionKind::Function,
            documentation: None,
        },
        CompletionSymbol {
            name: "StageLoadBuilder.await".into(),
            detail: "fn StageLoadBuilder.await() -> Stage".into(),
            kind: CompletionKind::Function,
            documentation: None,
        },
        CompletionSymbol {
            name: "Stage.setLightColor".into(),
            detail:
                "fn Stage.setLightColor(light: String, red: Float, green: Float, blue: Float)"
                    .into(),
            kind: CompletionKind::Function,
            documentation: None,
        },
        CompletionSymbol {
            name: "scene.movePicture".into(),
            detail: "fn scene.movePicture(id: String, x: Float, y: Float) -> PictureTransformBuilder"
                .into(),
            kind: CompletionKind::Function,
            documentation: None,
        },
        CompletionSymbol {
            name: "story.withInput".into(),
            detail: "fn story.withInput(prompt: String, handler: (String) -> Unit)".into(),
            kind: CompletionKind::Function,
            documentation: None,
        },
    ]);
    svc
}

fn hints_for(source: &str) -> Vec<InlayHint> {
    let mut svc = service_with_builtins();
    let snap = svc.open_or_update("scripts/main.hks", DocumentKind::Hks, source);
    for h in &snap.inlay_hints {
        assert!(
            source.is_char_boundary(h.offset),
            "hint offset {} is not a UTF-8 char boundary in {source:?}",
            h.offset
        );
    }
    snap.inlay_hints
}

#[test]
fn fluent_actor_stage_await_elvis_and_primitive_type_hints() {
    let src = concat!(
        "let akari = char(\"akari\")\n",
        "let builder = akari.pose(\"smile\")\n",
        "let room = stage.open(\"stages/classroom\").await()\n",
        "let score = profile.read<Int>(\"score\") ?: 0\n",
        "let dur = 300ms\n",
        "let speed = 1.5\n",
        "let greeting = f\"Hello, {akari.name}!\"\n",
        "let items = [10, 20, 30]\n",
        "let count = items.len()\n",
    );
    let hints = hints_for(src);
    let type_labels: Vec<(&str, &str, Option<&str>)> = hints
        .iter()
        .filter(|h| h.kind == InlayHintKind::Type)
        .map(|h| {
            let before = &src[..h.offset];
            let ident = before
                .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .next()
                .unwrap_or("");
            (ident, h.label.as_str(), h.insert_text.as_deref())
        })
        .collect();

    assert_eq!(
        type_labels,
        vec![
            ("akari", ": Actor", Some(": Actor")),
            ("builder", ": ActorBuilder", Some(": ActorBuilder")),
            ("room", ": Stage", Some(": Stage")),
            ("score", ": Int", Some(": Int")),
            ("dur", ": Duration", Some(": Duration")),
            ("speed", ": Float", Some(": Float")),
            ("greeting", ": String", Some(": String")),
            ("items", ": List<Int>", Some(": List<Int>")),
            ("count", ": Int", Some(": Int")),
        ]
    );

    // Every `Some(insert_text)` must produce a parse-clean HKS program when spliced at `offset`!
    for h in hints.iter().filter(|h| h.kind == InlayHintKind::Type) {
        let ins = h.insert_text.as_ref().expect("spellable insert_text");
        let mut materialized = src.to_string();
        materialized.insert_str(h.offset, ins);
        let parsed = SyntaxTree::parse(materialized.as_str());
        assert!(
            parsed.errors.is_empty(),
            "materializing {ins:?} at {} produced parse errors: {:?}",
            h.offset,
            parsed.errors
        );
    }
}

#[test]
fn task_await_generics_operators_branches_and_smart_casts() {
    let src = concat!(
        "struct Sword { attack: Int }\n",
        "struct Shield { defense: Int }\n",
        "fn fetchDamage() -> Task<Int> { todo() }\n",
        "fn inspect(gear: Sword | Shield, maybeHero: Actor?) {\n",
        "    let dmg = fetchDamage().await()\n",
        "    let Pick = if dmg > 10 { \"crit\" } else { null }\n",
        "    if gear is Sword {\n",
        "        let blade = gear\n",
        "        let atk = blade.attack\n",
        "    }\n",
        "    when (gear) {\n",
        "        is Shield -> {\n",
        "            let guard = gear\n",
        "        }\n",
        "        else -> {\n",
        "            let fallbackBlade = gear\n",
        "        }\n",
        "    }\n",
        "    if maybeHero == null { return }\n",
        "    let definiteHero = maybeHero\n",
        "}\n",
    );
    let hints = hints_for(src);
    let by_var: Vec<(String, String)> = hints
        .iter()
        .filter(|h| h.kind == InlayHintKind::Type)
        .map(|h| {
            let ident = src[..h.offset]
                .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .next()
                .unwrap()
                .to_string();
            (ident, h.label.clone())
        })
        .collect();

    assert_eq!(
        by_var,
        vec![
            ("dmg".into(), ": Int".into()),
            ("Pick".into(), ": String?".into()),
            ("blade".into(), ": Sword".into()),
            ("atk".into(), ": Int".into()),
            ("guard".into(), ": Shield".into()),
            ("fallbackBlade".into(), ": Sword".into()),
            ("definiteHero".into(), ": Actor".into()),
        ]
    );
}

#[test]
fn destructuring_tuples_structs_when_variants_and_indexing() {
    let src = concat!(
        "struct Point { x: Float, y: Float }\n",
        "let (code, msg) = (200, \"OK\")\n",
        "let nextCode = code + 1\n",
        "let pt = Point.{ x: 1.5, y: -2.5 }\n",
        "let .{ x, y } = pt\n",
        "let heroes = [char(\"akari\")]\n",
        "let lead = heroes[0]\n",
        "fn check(res: Result<Int, String>) {\n",
        "    when res {\n",
        "        .success(val) -> { let doubled = val * 2 },\n",
        "        .error(err) -> { let copy = err },\n",
        "    }\n",
        "}\n",
    );
    let hints = hints_for(src);
    let type_hints: Vec<(String, String, Option<String>)> = hints
        .iter()
        .filter(|h| h.kind == InlayHintKind::Type)
        .map(|h| {
            let ident = src[..h.offset]
                .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .next()
                .unwrap()
                .to_string();
            (ident, h.label.clone(), h.insert_text.clone())
        })
        .collect();

    // Note: `let pt = Point.{ ... }` is suppressed by the `Foo.{ ... }` anti-noise rule!
    assert_eq!(
        type_hints,
        vec![
            ("code".into(), ": Int".into(), None),
            ("msg".into(), ": String".into(), None),
            ("nextCode".into(), ": Int".into(), Some(": Int".into())),
            ("x".into(), ": Float".into(), None),
            ("y".into(), ": Float".into(), None),
            (
                "heroes".into(),
                ": List<Actor>".into(),
                Some(": List<Actor>".into()),
            ),
            ("lead".into(), ": Actor".into(), Some(": Actor".into())),
            ("val".into(), ": Int".into(), None),
            ("doubled".into(), ": Int".into(), Some(": Int".into())),
            ("err".into(), ": String".into(), None),
            ("copy".into(), ": String".into(), Some(": String".into())),
        ]
    );
}

#[test]
fn unannotated_lambda_parameters_infer_from_annotations_and_generic_calls() {
    let src = concat!(
        "fn transform<T, U>(items: List<T>, mapper: (T) -> U) -> List<U> { todo() }\n",
        "let adder: (Int, Int) -> Int = { a, b -> a + b }\n",
        "let actors = [char(\"akari\")]\n",
        "let names = transform(actors, { hero -> hero.name })\n",
        "story.withInput(\"Your name?\") { answer ->\n",
        "    let trimmed = answer.trim()\n",
        "}\n",
    );
    let hints = hints_for(src);
    let type_hints: Vec<(String, String, Option<String>)> = hints
        .iter()
        .filter(|h| h.kind == InlayHintKind::Type)
        .map(|h| {
            let ident = src[..h.offset]
                .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .next()
                .unwrap()
                .to_string();
            (ident, h.label.clone(), h.insert_text.clone())
        })
        .collect();

    assert_eq!(
        type_hints,
        vec![
            ("a".into(), ": Int".into(), Some(": Int".into())),
            ("b".into(), ": Int".into(), Some(": Int".into())),
            (
                "actors".into(),
                ": List<Actor>".into(),
                Some(": List<Actor>".into()),
            ),
            (
                "names".into(),
                ": List<String>".into(),
                Some(": List<String>".into()),
            ),
            ("hero".into(), ": Actor".into(), Some(": Actor".into())),
            ("answer".into(), ": String".into(), Some(": String".into())),
            ("trimmed".into(), ": String".into(), Some(": String".into())),
        ]
    );
}

#[test]
fn paren_arrow_lambda_recovery_and_nested_tuple_destructure_and_index() {
    let src = concat!(
        "fn apply(cb: (Int) -> Int) -> Int { cb(1) }\n",
        "let out = apply((x) -> { x * 2 })\n",
        "let nested = ((10, \"hi\"), true)\n",
        "let firstStr = nested.0.1\n",
        "let (var leftNum, (_, flag)) = (42, (1.5, false))\n",
        "let (annotatedA, annotatedB): (Int, String) = (1, \"two\")\n",
    );
    let hints = hints_for(src);
    let type_hints: Vec<(String, String, Option<String>)> = hints
        .iter()
        .filter(|h| h.kind == InlayHintKind::Type)
        .map(|h| {
            let ident = src[..h.offset]
                .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .next()
                .unwrap()
                .to_string();
            (ident, h.label.clone(), h.insert_text.clone())
        })
        .collect();
    assert_eq!(
        type_hints,
        vec![
            ("out".into(), ": Int".into(), Some(": Int".into())),
            ("x".into(), ": Int".into(), None),
            (
                "nested".into(),
                ": ((Int, String), Bool)".into(),
                Some(": ((Int, String), Bool)".into()),
            ),
            ("firstStr".into(), ": String".into(), Some(": String".into())),
            ("leftNum".into(), ": Int".into(), None),
            ("flag".into(), ": Bool".into(), None),
        ]
    );
}

#[test]
fn type_hint_anti_noise_suppression_rules() {
    let src = concat!(
        "struct Config { width: Int }\n",
        "fn doNothing() {}\n",
        "fn rawAny() -> Any { 1 }\n",
        "let explicit: Int = 42\n",
        "global let globalExplicit: String = \"ok\"\n",
        "let cfg = Config.{ width: 1920 }\n",
        "let unitVal = doNothing()\n",
        "let anyVal = rawAny()\n",
        "let emptyList = []\n",
        "let anonRec = .{ a: 1, b: \"two\" }\n",
        "let recField = anonRec.a\n",
    );
    let hints = hints_for(src);
    let type_hints: Vec<(&str, &str)> = hints
        .iter()
        .filter(|h| h.kind == InlayHintKind::Type)
        .map(|h| (&src[..h.offset], h.label.as_str()))
        .collect();

    // ONLY `recField` (`: Int`) should emit a type hint; every noisy/redundant binding above is suppressed!
    assert_eq!(type_hints.len(), 1, "unexpected type hints: {hints:?}");
    assert!(type_hints[0].0.ends_with("let recField"));
    assert_eq!(type_hints[0].1, ": Int");
}

#[test]
fn parameter_hints_fluent_tint_namespaced_calls_and_suffix_insert_text() {
    let src = concat!(
        "let akari = char(\"akari\")\n",
        "akari.pose(\"smile\").tint(255, 128, 64, 200)\n",
        "scene.movePicture(\"card\", 120, -40)\n",
        "let st = stage.open(\"room\").await()\n",
        "st.setLightColor(\"sun\", 1.0, 0.9, 0.8)\n",
    );
    let hints = hints_for(src);
    let param_hints: Vec<(&str, Option<&str>, &str)> = hints
        .iter()
        .filter(|h| h.kind == InlayHintKind::Parameter)
        .map(|h| {
            let arg_preview = src[h.offset..]
                .split([',', ')'])
                .next()
                .unwrap_or("")
                .trim();
            (h.label.as_str(), h.insert_text.as_deref(), arg_preview)
        })
        .collect();

    assert_eq!(
        param_hints,
        vec![
            ("red: ", None, "255"),
            ("green: ", None, "128"),
            ("blue: ", None, "64"),
            ("alpha: ", Some("alpha: "), "200"),
            ("id: ", None, "\"card\""),
            ("x: ", None, "120"),
            ("y: ", Some("y: "), "-40"),
            ("light: ", None, "\"sun\""),
            ("red: ", None, "1.0"),
            ("green: ", None, "0.9"),
            ("blue: ", Some("blue: "), "0.8"),
        ]
    );
}

#[test]
fn parameter_hints_default_skipped_overloads_and_all_anti_noise_rules() {
    let src = concat!(
        "fn setFlag(enabled: Bool) {}\n",
        "fn setEnabled(enabled: Bool) {}\n",
        "fn connect(host: String, port: Int = 8080, timeout: Duration = 5s, tls: Bool = true) {}\n",
        "fn mystery(_: Int, arg0: Int, param1: Int) {}\n",
        "\n",
        "// 1-arg calls stay clean:\n",
        "let akari = char(\"akari\")\n",
        "bg(\"classroom\")\n",
        "akari.pose(\"smile\").time(300ms).scale(1.2)\n",
        "text(\"Hi\")\n",
        "button(\"Start\") {\n",
        "    setFlag(true)\n",
        "    setEnabled(true)\n",
        "}\n",
        "\n",
        "// Matching ident & member tail suppression:\n",
        "let red = 255\n",
        "let GREEN = 128\n",
        "let blue = 64\n",
        "let alpha = 200\n",
        "akari.tint(red, GREEN, blue, alpha)\n",
        "struct PicPos { id: String, x: Float, y: Float }\n",
        "fn placePic(pic: PicPos) {\n",
        "    scene.movePicture(pic.id, pic.x, pic.y)\n",
        "}\n",
        "\n",
        "// Default-skipped labeled suffix & safe insert_text:\n",
        "connect(\"127.0.0.1\", timeout: 2s)\n",
        "akari.tint(255, 128, blue: 64, alpha: 200)\n",
        "\n",
        "// Wildcard `_` and synthetic `arg0`/`param1` suppressed:\n",
        "mystery(1, 2, 3)\n",
    );
    let hints = hints_for(src);
    let param_hints: Vec<(&str, Option<&str>, &str)> = hints
        .iter()
        .filter(|h| h.kind == InlayHintKind::Parameter)
        .map(|h| {
            let arg_preview = src[h.offset..]
                .split([',', ')'])
                .next()
                .unwrap_or("")
                .trim();
            (h.label.as_str(), h.insert_text.as_deref(), arg_preview)
        })
        .collect();

    assert_eq!(
        param_hints,
        vec![
            // Sole bare Bool where callee `setFlag` does NOT contain `enabled`:
            ("enabled: ", Some("enabled: "), "true"),
            // `connect("127.0.0.1", timeout: 2s)`: all subsequent args (`timeout: 2s`) are labeled,
            // so `host: ` CAN be safely materialized! `timeout: 2s` is skipped because already labeled.
            ("host: ", Some("host: "), "\"127.0.0.1\""),
            // `akari.tint(255, 128, blue: 64, alpha: 200)`:
            // `255` (`red: `) has unlabeled `128` after it -> `insert_text: None`;
            // `128` (`green: `) is followed ONLY by labeled `blue: 64, alpha: 200` -> `insert_text: Some("green: ")`!
            ("red: ", None, "255"),
            ("green: ", Some("green: "), "128"),
        ]
    );
}

#[test]
fn overloaded_host_callables_bind_exact_parameter_names_by_argument_types() {
    let mut svc = service_with_builtins();
    let mut host = vec![
        CompletionSymbol {
            name: "render.plot".into(),
            detail: "fn render.plot(x: Int, y: Int) -> Int".into(),
            kind: CompletionKind::Function,
            documentation: None,
        },
        CompletionSymbol {
            name: "render.plot".into(),
            detail: "fn render.plot(title: String, scale: Float) -> String".into(),
            kind: CompletionKind::Function,
            documentation: None,
        },
    ];
    host.push(CompletionSymbol {
        name: "char".into(),
        detail: "fn char(name: String) -> Actor".into(),
        kind: CompletionKind::Function,
        documentation: None,
    });
    svc.set_host_symbols(host);

    let src = concat!(
        "let a = render.plot(10, 20)\n",
        "let b = render.plot(\"Wave\", 1.5)\n",
    );
    let snap = svc.open_or_update("scripts/overload.hks", DocumentKind::Hks, src);

    let summary: Vec<(InlayHintKind, &str)> = snap
        .inlay_hints
        .iter()
        .map(|h| (h.kind, h.label.as_str()))
        .collect();

    assert_eq!(
        summary,
        vec![
            (InlayHintKind::Type, ": Int"),
            (InlayHintKind::Parameter, "x: "),
            (InlayHintKind::Parameter, "y: "),
            (InlayHintKind::Type, ": String"),
            (InlayHintKind::Parameter, "title: "),
            (InlayHintKind::Parameter, "scale: "),
        ]
    );
}

#[test]
fn cross_module_calls_imports_hson_and_config_filtering() {
    let mut svc = service_with_builtins();
    svc.set_project_module_source(
        "scripts/common/math.hks",
        Some("scripts.common.math"),
        "global fn clampScore(score: Int, minVal: Int = 0, maxVal: Int = 100) -> Int { score }\n",
    );

    let src = concat!(
        "let .{ clampScore } = @common.math\n",
        "let s1 = @common.math.clampScore(85, maxVal: 90)\n",
        "let s2 = clampScore(42, 10, 50)\n",
    );
    let snap = svc.update_for_editor(
        "scripts/chapter1.hks",
        DocumentKind::Hks,
        Some("scripts.chapter1"),
        src,
    );

    let all: Vec<(InlayHintKind, String, Option<String>)> = snap
        .inlay_hints
        .iter()
        .map(|h| (h.kind, h.label.clone(), h.insert_text.clone()))
        .collect();

    assert_eq!(
        all,
        vec![
            (InlayHintKind::Type, ": Int".into(), Some(": Int".into())),
            (
                InlayHintKind::Parameter,
                "score: ".into(),
                Some("score: ".into()),
            ),
            (InlayHintKind::Type, ": Int".into(), Some(": Int".into())),
            (InlayHintKind::Parameter, "score: ".into(), None),
            (InlayHintKind::Parameter, "minVal: ".into(), None),
            (
                InlayHintKind::Parameter,
                "maxVal: ".into(),
                Some("maxVal: ".into()),
            ),
        ]
    );

    // Config filtering:
    let types_only = svc.inlay_hints_with_config(
        "scripts/chapter1.hks",
        None,
        InlayHintConfig {
            enabled: true,
            type_hints: true,
            parameter_hints: false,
        },
    );
    assert_eq!(types_only.len(), 2);
    assert!(types_only.iter().all(|h| h.kind == InlayHintKind::Type));

    let disabled = svc.inlay_hints_with_config(
        "scripts/chapter1.hks",
        None,
        InlayHintConfig {
            enabled: false,
            type_hints: true,
            parameter_hints: true,
        },
    );
    assert!(disabled.is_empty());

    // Range filtering:
    let line2_start = src.find("let s2").unwrap();
    let line2_hints = svc.inlay_hints(
        "scripts/chapter1.hks",
        Some(Span {
            start: line2_start,
            end: src.len(),
        }),
    );
    assert_eq!(line2_hints.len(), 4);

    // HSON documents never emit inlay hints:
    let hson_snap = svc.open_or_update("config.hson", DocumentKind::Hson, ".{ a: 1, b: \"hi\" }");
    assert!(hson_snap.inlay_hints.is_empty());
}

#[test]
fn mid_edit_syntax_error_preserves_hints_on_untouched_lines_and_unicode_offsets() {
    let src = concat!(
        "let 主人公 = char(\"あかり😀\")\n",
        "主人公.tint(255, 128, 64, 200)\n",
        "let broken = \n",
    );
    let hints = hints_for(src);
    assert_eq!(hints.len(), 5);
    assert_eq!(hints[0].kind, InlayHintKind::Type);
    assert_eq!(hints[0].label, ": Actor");
    assert_eq!(&src[..hints[0].offset], "let 主人公");
    assert_eq!(hints[1].label, "red: ");
    assert_eq!(hints[4].label, "alpha: ");
}

#[test]
fn string_interpolation_parameter_hints_and_var_reassignment_invalidation() {
    let src = concat!(
        "struct Sword { attack: Int }\n",
        "struct Shield { defense: Int }\n",
        "fn demo(init: Sword | Shield) {\n",
        "    var gear: Sword | Shield = init\n",
        "    if gear is Sword {\n",
        "        let beforeAssign = gear\n",
        "        gear = Shield.{ defense: 10 }\n",
        "        let afterAssign = gear\n",
        "    }\n",
        "    let akari = char(\"akari\")\n",
        "    let msg = f\"Preview {akari.tint(255, 128, 64, 200)}\"\n",
        "}\n",
    );
    let hints = hints_for(src);

    let type_hints: Vec<(&str, &str)> = hints
        .iter()
        .filter(|h| h.kind == InlayHintKind::Type)
        .map(|h| {
            let ident = src[..h.offset]
                .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .next()
                .unwrap();
            (ident, h.label.as_str())
        })
        .collect();
    assert_eq!(
        type_hints,
        vec![
            ("beforeAssign", ": Sword"),
            ("afterAssign", ": Sword | Shield"),
            ("akari", ": Actor"),
            ("msg", ": String"),
        ]
    );

    let param_hints: Vec<(&str, &str)> = hints
        .iter()
        .filter(|h| h.kind == InlayHintKind::Parameter)
        .map(|h| {
            let rest = &src[h.offset..];
            let arg = rest.split([',', ')']).next().unwrap().trim();
            (h.label.as_str(), arg)
        })
        .collect();
    assert_eq!(
        param_hints,
        vec![
            ("red: ", "255"),
            ("green: ", "128"),
            ("blue: ", "64"),
            ("alpha: ", "200"),
        ]
    );
}

#[test]
fn safe_tuple_projection_preserves_nested_optional_layer() {
    let src = concat!(
        "let t: (Int?, Int)? = (null, 0)\n",
        "let n = t?.0\n",
        "let unwrapped = n!\n",
        "let plain = t?.1\n",
    );
    let hints = hints_for(src);
    let type_hints: Vec<(String, String, Option<String>)> = hints
        .iter()
        .filter(|h| h.kind == InlayHintKind::Type)
        .map(|h| {
            let ident = src[..h.offset]
                .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .next()
                .unwrap()
                .to_string();
            (ident, h.label.clone(), h.insert_text.clone())
        })
        .collect();
    assert_eq!(
        type_hints,
        vec![
            (
                "n".into(),
                ": Optional<Int?>".into(),
                Some(": Optional<Int?>".into()),
            ),
            ("unwrapped".into(), ": Int?".into(), Some(": Int?".into())),
            ("plain".into(), ": Int?".into(), Some(": Int?".into())),
        ]
    );
}

#[test]
fn context_bearing_callable_types_render_and_infer_generics_in_inlay_hints() {
    let src = concat!(
        "struct Modal<P, R> { props: P }\n",
        "struct UiNode { text: String }\n",
        "@:context(modal: Modal<String, Int>)\n",
        "fn confirmView() -> UiNode { UiNode.{ text: modal.props } }\n",
        "fn openModal<P, R>(component: @:context(Modal<P, R>) () -> UiNode, props: P) -> R { panic(\"host\") }\n",
        "let viewRef = confirmView\n",
        "let answer = openModal(confirmView, \"Delete?\")\n",
    );
    let hints = hints_for(src);
    let type_hints: Vec<(String, String)> = hints
        .iter()
        .filter(|h| h.kind == InlayHintKind::Type)
        .map(|h| {
            let ident = src[..h.offset]
                .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .next()
                .unwrap()
                .to_string();
            (ident, h.label.clone())
        })
        .collect();
    assert_eq!(
        type_hints,
        vec![
            (
                "viewRef".into(),
                ": @:context(Modal<String, Int>) () -> UiNode".into(),
            ),
            ("answer".into(), ": Int".into()),
        ]
    );
}

#[test]
fn r2_p2_05_and_06_exact_first_context_unification_and_parenthesized_callable_union() {
    let src = concat!(
        "@:context(i: Int, s: String)\n",
        "fn show() {}\n",
        "fn pick<T>(f: @:context(T, Int) () -> Unit) -> T? { null }\n",
        "let picked = pick(show)\n",
        "fn choose(flag: Bool) -> (@:context(Int) () -> String) | Bool {\n",
        "    if flag { true } else { { @:context(n: Int) in \"ok\" } }\n",
        "}\n",
        "let unionVal = choose(true)\n",
    );
    let hints = hints_for(src);
    let type_hints: Vec<(String, String)> = hints
        .iter()
        .filter(|h| h.kind == InlayHintKind::Type)
        .map(|h| {
            let ident = src[..h.offset]
                .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .next()
                .unwrap()
                .to_string();
            (ident, h.label.clone())
        })
        .collect();
    assert!(
        type_hints.contains(&("picked".into(), ": String?".into())),
        "expected exact-first context match to infer String?, got: {type_hints:?}"
    );
    assert!(
        type_hints.contains(&(
            "unionVal".into(),
            ": (@:context(Int) () -> String) | Bool".into()
        )),
        "expected parenthesized callable arm in union hint, got: {type_hints:?}"
    );
}

#[test]
fn nested_when_patterns_if_let_while_let_and_null_smart_cast_inlay_hints() {
    let src = concat!(
        "enum Leaf { val(Int), empty }\n",
        "enum Tree { pair((Leaf, String?)) }\n",
        "fn nextItem() -> String? { null }\n",
        "fn demo(nested: Optional<Int?>, pair: (String?, Int?), tree: Tree, opt: Int?, flag: Bool) -> Int {\n",
        "    let _a = when nested {\n",
        "        .some(.some(t)) -> t\n",
        "        .some(.none) -> 0\n",
        "        .none -> -1\n",
        "    }\n",
        "    let _b = when pair {\n",
        "        (.some(first), .none) -> first\n",
        "        else -> \"\"\n",
        "    }\n",
        "    let _c = when tree {\n",
        "        .pair((.val(leafNum), .some(label))) -> {\n",
        "            let _ = label\n",
        "            leafNum\n",
        "        }\n",
        "        else -> 0\n",
        "    }\n",
        "    let _d = when nested {\n",
        "        .some(inner) if inner != null -> {\n",
        "            let narrowedInner = inner\n",
        "            narrowedInner\n",
        "        }\n",
        "        else -> 0\n",
        "    }\n",
        "    let _e = when opt {\n",
        "        null if flag -> 0\n",
        "        else -> {\n",
        "            let stillOpt = opt\n",
        "            stillOpt ?: 0\n",
        "        }\n",
        "    }\n",
        "    let _f = when opt {\n",
        "        null -> 0\n",
        "        else -> {\n",
        "            let nonNullElse = opt\n",
        "            nonNullElse\n",
        "        }\n",
        "    }\n",
        "    if let .some(ifInner) = nested, ifInner != null, let .some(ifNum) = opt {\n",
        "        let sum = ifInner + ifNum\n",
        "    }\n",
        "    while let .some(item) = nextItem() {\n",
        "        let copy = item\n",
        "    }\n",
        "    if let .none = opt { return 0 }\n",
        "    let afterGuard = opt\n",
        "    afterGuard\n",
        "}\n",
    );
    let hints = hints_for(src);
    let type_hints: Vec<(String, String)> = hints
        .iter()
        .filter(|h| h.kind == InlayHintKind::Type)
        .map(|h| {
            let ident = src[..h.offset]
                .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .next()
                .unwrap()
                .to_string();
            (ident, h.label.clone())
        })
        .collect();

    for expected in [
        ("t", ": Int"),
        ("first", ": String"),
        ("leafNum", ": Int"),
        ("label", ": String"),
        ("inner", ": Int?"),
        ("narrowedInner", ": Int"),
        ("stillOpt", ": Int?"),
        ("nonNullElse", ": Int"),
        ("ifInner", ": Int?"),
        ("ifNum", ": Int"),
        ("sum", ": Int"),
        ("item", ": String"),
        ("copy", ": String"),
        ("afterGuard", ": Int"),
    ] {
        assert!(
            type_hints.contains(&(expected.0.into(), expected.1.into())),
            "missing expected inlay hint {expected:?} in {type_hints:?}"
        );
    }
}
