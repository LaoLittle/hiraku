//! Registration, compilation, and immutable native host schema.
use crate::script::animation::register_animation_api;
use crate::script::capabilities::ui_roles::{UiRole, UiRoleCodec};
use crate::script::capabilities::{
    CameraProjection, CameraScope, StoryHostContext, actor_patch, async_capability_placeholder,
    clock, geometry, movie, native_api, post_process, profile_api, random_api, scene_visuals,
    scoped_api, sound, spatial_stage, storage, story_api, ui_api, ui_overlay, ui_roles,
};
use crate::script::navigation::NavigationResetValue;
use crate::storage::UserSettings;
use hiraku_script::native::{HksScriptType, NativeRegistry};
use hiraku_script::{
    BuiltinId, BuiltinManifest, Bytecode, RenderOptions, ScriptType, SourceMap, Value,
    parse_program, render_diagnostics,
};
use std::collections::BTreeMap;
/// Manifest used by the direct whole-story HKS runtime. Async capabilities are
/// registered here so the generic compiler can resolve them without engine AST lowering.
pub(crate) fn story_manifest() -> BuiltinManifest {
    story_registry().manifest()
}

#[cfg(test)]
pub(crate) fn compile_story_bytecode(path: &str, source: &str) -> Result<Bytecode, String> {
    compile_story_bytecode_with_options(path, source, RenderOptions::plain())
}

pub(crate) fn compile_story_bytecode_with_options(
    path: &str,
    source: &str,
    render_options: RenderOptions,
) -> Result<Bytecode, String> {
    let mut sources = SourceMap::new();
    let source_id = sources.insert(path, source);
    let program = parse_program(source).map_err(|errors| {
        let diagnostics = errors
            .into_iter()
            .map(|error| error.diagnostic(source_id.clone()))
            .collect::<Vec<_>>();
        render_diagnostics(&diagnostics, &sources, render_options)
    })?;
    if !program.warnings.is_empty() {
        let diagnostics = program
            .warnings
            .iter()
            .map(|warning| warning.diagnostic(source_id.clone()))
            .collect::<Vec<_>>();
        let rendered = render_diagnostics(&diagnostics, &sources, render_options);
        crate::script::emit_script_diagnostic("HKS compiler warning:", &rendered);
    }
    let project = crate::script::project::compile_library_project(
        vec![hiraku_script::ScriptSource {
            path: path.into(),
            source: source.into(),
            namespace: None,
        }],
        render_options,
    )?;
    Ok((*project.program.modules[project.paths[path].0 as usize].bytecode).clone())
}

pub(crate) fn engine_globals(settings: &UserSettings) -> BTreeMap<String, Value> {
    BTreeMap::from([(
        "settings".to_string(),
        Value::Map(hiraku_script::IndexMap::from([
            (
                "bgmVolume".to_string(),
                Value::Number(f64::from(settings.bgm_volume)),
            ),
            (
                "voiceVolume".to_string(),
                Value::Number(f64::from(settings.voice_volume)),
            ),
            (
                "sfxVolume".to_string(),
                Value::Number(f64::from(settings.sfx_volume)),
            ),
        ])),
    )])
}

#[hiraku_script::hks_module("display", effect = query)]
mod display_query {
    use crate::script::capabilities::StoryHostContext;
    use hiraku_script::native::NativeError;
    #[hks(name = "screenEffects")]
    fn screen_effects(context: &mut StoryHostContext) -> Result<bool, NativeError> {
        Ok(!context.suppress_screen_effects)
    }
}

/// `localization.lang` / `localization.secondary` / `localization.languages()`
/// for Story VM, matching the UI VM API in `ui_vm/registration.rs`.
fn register_localization(registry: &mut NativeRegistry<StoryHostContext>) {
    use crate::script::capabilities::StoryEffect;
    use hiraku_script::{FunctionSignature, NativeEffect, NativeReplayPolicy, native::NativeError};
    let signature = |parameters, result| FunctionSignature {
        receiver: None,
        parameters,
        variadic: None,
        result,
        auto_bounds: Vec::new(),
    };
    let get = registry
        .register_raw_fn("localization::get#lang", NativeEffect::Query, |ctx: &mut StoryHostContext, _| {
            Ok(Value::String(ctx.localization.language().to_owned()))
        })
        .expect("story localization getter registers once");
    registry
        .set_signature(get, signature(vec![], ScriptType::String))
        .expect("story localization getter signature");
    let set = registry
        .register_raw_fn("localization::set#lang", NativeEffect::Effect, |ctx: &mut StoryHostContext, call| {
            let [language] = call.arguments.as_slice() else {
                return Err(NativeError::Arity { expected: 1, actual: call.arguments.len() });
            };
            let Value::String(language) = &language.value else {
                return Err(NativeError::TypeMismatch("String"));
            };
            if !ctx.localization.is_declared(language) {
                return Err(NativeError::message(format!(
                    "language `{language}` is not declared in settings.hson `localization.languages`"
                )));
            }
            ctx.localization.preview_language(language);
            ctx.push_effect(StoryEffect::SetPreference(
                crate::storage::PreferenceChange::Language(language.clone()),
            ));
            Ok(Value::Unit)
        })
        .expect("story localization setter registers once");
    registry
        .set_signature(set, signature(vec![ScriptType::String], ScriptType::Unit))
        .expect("story localization setter signature");
    registry
        .set_replay_policy(set, NativeReplayPolicy::Skip)
        .expect("story localization setter replay policy");

    let optional = ScriptType::Optional(Box::new(ScriptType::String));
    let get = registry
        .register_raw_fn("localization::get#secondary", NativeEffect::Query, |ctx: &mut StoryHostContext, _| {
            Ok(Value::Optional(
                ctx.localization
                    .secondary_language()
                    .map(|id| Box::new(Value::String(id.to_owned()))),
            ))
        })
        .expect("story secondary language getter registers once");
    registry
        .set_signature(get, signature(vec![], optional.clone()))
        .expect("story secondary language getter signature");
    let set = registry
        .register_raw_fn("localization::set#secondary", NativeEffect::Effect, |ctx: &mut StoryHostContext, call| {
            let [language] = call.arguments.as_slice() else {
                return Err(NativeError::Arity { expected: 1, actual: call.arguments.len() });
            };
            let value = match &language.value {
                Value::Optional(None) => None,
                Value::Optional(Some(value)) => Some(value.as_ref()),
                value => Some(value),
            };
            let language = match value {
                None => None,
                Some(Value::String(id)) => Some(id.clone()),
                Some(_) => return Err(NativeError::TypeMismatch("String?")),
            };
            if let Some(language) = &language && !ctx.localization.is_declared(language) {
                return Err(NativeError::message(format!(
                    "language `{language}` is not declared in settings.hson `localization.languages`"
                )));
            }
            ctx.localization.preview_secondary_language(language.as_deref());
            ctx.push_effect(StoryEffect::SetPreference(
                crate::storage::PreferenceChange::SecondaryLanguage(language),
            ));
            Ok(Value::Unit)
        })
        .expect("story secondary language setter registers once");
    registry
        .set_signature(set, signature(vec![optional], ScriptType::Unit))
        .expect("story secondary language setter signature");
    registry
        .set_replay_policy(set, NativeReplayPolicy::Skip)
        .expect("story secondary language setter replay policy");

    let languages = registry
        .register_selector_raw_fn("localization", "languages", NativeEffect::Query, |ctx: &mut StoryHostContext, _| {
            let languages = ctx
                .localization
                .settings()
                .map_or(&[][..], |settings| settings.languages.as_slice());
            Ok(Value::List(
                languages
                    .iter()
                    .map(|language| {
                        Value::Map(hiraku_script::IndexMap::from([
                            ("id".to_string(), Value::String(language.id.clone())),
                            ("name".to_string(), Value::String(language.name.clone())),
                        ]))
                    })
                    .collect(),
            ))
        })
        .expect("story localization languages register once");
    let entry = ScriptType::Record(BTreeMap::from([
        ("id".to_string(), ScriptType::String),
        ("name".to_string(), ScriptType::String),
    ]));
    registry
        .set_signature(languages, signature(vec![], ScriptType::List(Box::new(entry))))
        .expect("story localization languages signature");
}

fn registry() -> NativeRegistry<StoryHostContext> {
    let mut registry = NativeRegistry::new();
    crate::script::text::register_markup(&mut registry);
    register_localization(&mut registry);
    display_query::register_hks(&mut registry).expect("display query registers once");
    clock::register(&mut registry);
    scene_visuals::register(&mut registry);
    post_process::register(&mut registry);
    spatial_stage::register(&mut registry);
    sound::register(&mut registry);
    movie::register(&mut registry);
    storage::register(&mut registry);
    actor_patch::register(&mut registry);
    geometry::register(&mut registry);
    CameraScope::register_hks(&mut registry)
        .expect("CameraScope API registration must be internally consistent");
    CameraProjection::register_hks(&mut registry)
        .expect("CameraProjection API registration must be internally consistent");
    register_animation_api(&mut registry)
        .expect("animation API registration must be internally consistent");
    NavigationResetValue::register_hks(&mut registry)
        .expect("navigation reset API registration must be internally consistent");
    registry
        .define_global(
            "settings",
            ScriptType::Record(BTreeMap::from([
                ("bgmVolume".to_string(), ScriptType::Float),
                ("voiceVolume".to_string(), ScriptType::Float),
                ("sfxVolume".to_string(), ScriptType::Float),
            ])),
        )
        .expect("engine settings schema must be defined once");
    native_api::register_hks(&mut registry)
        .expect("story native API registration must be internally consistent");
    for (owner, method, help) in [
        (
            "CameraBuilder",
            "time",
            "time accepts Duration; use .time(500ms) or .time(1s * seconds)",
        ),
        (
            "scene",
            "hideCharacters",
            "remove positional fade time; use scene.hideCharacters().time(duration)",
        ),
    ] {
        let id = registry
            .manifest()
            .resolve_selector(owner, method)
            .expect("engine timing method is registered");
        registry
            .set_migration_hint(id, help)
            .expect("engine timing migration hint");
    }
    for (selector, help) in [
        (
            "hide",
            "old positional duration was removed; use .hide().time(duration), for example .hide().time(200ms)",
        ),
        (
            "time",
            "time accepts Duration; use .time(300ms) or .time(1s * seconds)",
        ),
        (
            "oscillate",
            "wave periods accept Duration; use .oscillate(amplitude, 100ms, 200ms)",
        ),
        (
            "jitter",
            "wave interval accepts Duration; use .jitter(amplitude, 40ms)",
        ),
    ] {
        registry
            .set_selector_migration_hint("Actor", selector, help)
            .expect("Actor wrapper migration hint");
    }
    for name in [
        "intrinsics.engine.say",
        "intrinsics.engine.presentDialogue",
        "intrinsics.engine.writeDialogue",
        "intrinsics.engine.continueDialogue",
        "intrinsics.engine.actorBuilderSay",
    ] {
        let id = registry
            .manifest()
            .resolve(name)
            .expect("dialogue primitive is registered");
        registry
            .require_capability(id, crate::script::stdlib::DIALOGUE_CAPABILITY)
            .expect("dialogue primitive capability is valid");
    }
    for name in [
        "intrinsics.engine.actorIdentity",
        "intrinsics.engine.aliasActor",
        "intrinsics.engine.cloneActor",
        "intrinsics.engine.placeActor",
    ] {
        let id = registry
            .manifest()
            .resolve(name)
            .expect("actor primitive is registered");
        registry
            .require_capability(id, crate::script::stdlib::ACTOR_CAPABILITY)
            .expect("actor capability");
    }
    story_api::register_hks(&mut registry)
        .expect("story navigation API registration must be internally consistent");
    registry
}

fn story_registry() -> NativeRegistry<StoryHostContext> {
    let mut registry = registry();
    random_api::register_hks(&mut registry).expect("random API registration");
    profile_api::register_hks(&mut registry).expect("profile API must register once");
    ui_roles::register(&mut registry);
    let ui_node = ScriptType::Named(registry.define_type("UiNode"));
    scoped_api::register(&mut registry, ui_node.clone());
    ui_api::register_hks(&mut registry)
        .expect("story UI API registration must be internally consistent");
    ui_overlay::register(&mut registry, ui_node.clone());
    let role = UiRole::hks_script_type(&mut registry);
    let open_id = hiraku_script::native::stable_builtin_id("ui.open");
    let open_r_sym = registry.define_type("__ui_open_R");
    let open_p_sym = registry.define_type("__ui_open_P");
    let open_r = ScriptType::TypeParameter(open_r_sym);
    let open_p = ScriptType::TypeParameter(open_p_sym);
    // Overload 1: ui.open<R>(component: Fn(Fn(R) -> Unit) -> UiNode) -> R
    registry
        .set_signature(
            open_id,
            hiraku_script::FunctionSignature {
                receiver: None,
                parameters: vec![ScriptType::Callable {
                    receiver: None,
                    parameters: vec![ScriptType::Callable {
                        receiver: None,
                        parameters: vec![open_r.clone()],
                        result: Box::new(ScriptType::Unit),
                    }],
                    result: Box::new(ui_node.clone()),
                }],
                variadic: None,
                result: open_r.clone(),
                auto_bounds: Vec::new(),
            },
        )
        .expect("ui.open primary signature");
    // Overload 2: ui.open(component: Fn(Fn() -> Unit) -> UiNode) -> Unit
    registry
        .add_overload(
            open_id,
            hiraku_script::FunctionSignature {
                receiver: None,
                parameters: vec![ScriptType::Callable {
                    receiver: None,
                    parameters: vec![ScriptType::Callable {
                        receiver: None,
                        parameters: Vec::new(),
                        result: Box::new(ScriptType::Unit),
                    }],
                    result: Box::new(ui_node.clone()),
                }],
                variadic: None,
                result: ScriptType::Unit,
                auto_bounds: Vec::new(),
            },
        )
        .expect("ui.open unit-close overload");
    // Overload 3: ui.open<P: Serialize + Deserialize, R>(component: Fn(P, Fn(R) -> Unit) -> UiNode, props: P) -> R
    registry
        .add_overload(
            open_id,
            hiraku_script::FunctionSignature {
                receiver: None,
                parameters: vec![
                    ScriptType::Callable {
                        receiver: None,
                        parameters: vec![
                            open_p.clone(),
                            ScriptType::Callable {
                                receiver: None,
                                parameters: vec![open_r.clone()],
                                result: Box::new(ScriptType::Unit),
                            },
                        ],
                        result: Box::new(ui_node.clone()),
                    },
                    open_p.clone(),
                ],
                variadic: None,
                result: open_r,
                auto_bounds: vec![
                    (open_p_sym, "Serialize".into()),
                    (open_p_sym, "Deserialize".into()),
                ],
            },
        )
        .expect("ui.open props+result overload");
    // Overload 4: ui.open<P: Serialize + Deserialize>(component: Fn(P, Fn() -> Unit) -> UiNode, props: P) -> Unit
    registry
        .add_overload(
            open_id,
            hiraku_script::FunctionSignature {
                receiver: None,
                parameters: vec![
                    ScriptType::Callable {
                        receiver: None,
                        parameters: vec![
                            open_p.clone(),
                            ScriptType::Callable {
                                receiver: None,
                                parameters: Vec::new(),
                                result: Box::new(ScriptType::Unit),
                            },
                        ],
                        result: Box::new(ui_node),
                    },
                    open_p.clone(),
                ],
                variadic: None,
                result: ScriptType::Unit,
                auto_bounds: vec![
                    (open_p_sym, "Serialize".into()),
                    (open_p_sym, "Deserialize".into()),
                ],
            },
        )
        .expect("ui.open props+unit-close overload");
    // Overload 5: ui.open(role: UiRole) -> Unit
    registry
        .add_overload(
            open_id,
            hiraku_script::FunctionSignature {
                receiver: None,
                parameters: vec![role.clone()],
                variadic: None,
                result: ScriptType::Unit,
                auto_bounds: Vec::new(),
            },
        )
        .expect("ui.open role overload");
    // Overload 6: ui.open<P: Serialize + Deserialize>(role: UiRole, props: P) -> Unit
    registry
        .add_overload(
            open_id,
            hiraku_script::FunctionSignature {
                receiver: None,
                parameters: vec![role, open_p],
                variadic: None,
                result: ScriptType::Unit,
                auto_bounds: vec![
                    (open_p_sym, "Serialize".into()),
                    (open_p_sym, "Deserialize".into()),
                ],
            },
        )
        .expect("ui.open role+props overload");
    registry.removed_function("ui.open_any", "use ui.open(@ui.module.fn) or ui.open(@ui.module.fn, props)")
        .expect("removed raw UI diagnostic");
    for (old, help) in [
        ("clearText", "use printer.clear()"),
        (
            "story.inputEnabled",
            "use story.input(.{ enabled: value }) or story.withInput(mode) { ... }",
        ),
        (
            "story.inputPermissions",
            "use story.input(.{ permissions: value })",
        ),
        (
            "story.setFastForward",
            "use story.input(.{ fastForward: value })",
        ),
    ] {
        registry
            .removed_function(old, help)
            .expect("removed author API has one migration hint");
    }
    registry
        .removed_function("wait", "task.await()")
        .expect("removed task wait diagnostic");
    let await_task = registry
        .register_raw_fn(
            "await",
            hiraku_script::NativeEffect::Control,
            async_capability_placeholder,
        )
        .expect("await registration must be unique");
    registry
        .set_signature(
            await_task,
            hiraku_script::FunctionSignature {
                receiver: Some(ScriptType::Task),
                parameters: vec![],
                variadic: None,
                result: ScriptType::Unit,
                auto_bounds: Vec::new(),
            },
        )
        .expect("await has a typed task receiver");
    for name in ["seq", "par"] {
        let builtin = registry
            .register_raw_fn(
                name,
                hiraku_script::NativeEffect::Control,
                async_capability_placeholder,
            )
            .expect("task closure builtin registration must be unique");
        registry
            .set_signature(
                builtin,
                hiraku_script::FunctionSignature {
                    receiver: None,
                    parameters: vec![ScriptType::Function],
                    variadic: None,
                    result: ScriptType::Task,
                    auto_bounds: Vec::new(),
                },
            )
            .expect("task closure signature must target its registered builtin");
        registry
            .set_authoring_metadata(
                builtin,
                hiraku_script::NativeAuthoringMeta::new()
                    .with_display_label(if name == "seq" { "Sequence" } else { "Parallel" })
                    .with_category("Flow")
                    .with_role("trailingBody")
                    .with_parameters(vec![
                        hiraku_script::NativeParamAuthoringMeta::from_rust_ident("body")
                            .with_display_label("Body")
                            .with_role("trailingBody"),
                    ]),
            )
            .expect("task closure authoring metadata");
    }
    let open_comp = || {
        hiraku_script::NativeParamAuthoringMeta::from_rust_ident("component")
            .with_display_label("Component")
    };
    let open_props = || {
        hiraku_script::NativeParamAuthoringMeta::from_rust_ident("props")
            .with_display_label("Props")
    };
    registry
        .set_authoring_metadata(
            open_id,
            hiraku_script::NativeAuthoringMeta::new()
                .with_display_label("Open Modal UI")
                .with_category("ui")
                .with_parameters(vec![open_comp()])
                .with_overload_parameters(vec![
                    vec![open_comp()],
                    vec![open_comp(), open_props()],
                    vec![open_comp(), open_props()],
                    vec![open_comp()],
                    vec![open_comp(), open_props()],
                ]),
        )
        .expect("ui.open authoring metadata");
    let builder_type = registry.define_type("ChoiceBuilder");
    let choice_builder_lambda = ScriptType::Callable {
        receiver: Some(Box::new(ScriptType::Named(builder_type))),
        parameters: Vec::new(),
        result: Box::new(ScriptType::Unit),
    };
    let choice = registry
        .register_raw_fn(
            "choice",
            hiraku_script::NativeEffect::Control,
            async_capability_placeholder,
        )
        .expect("built-in `choice` registration must be unique");
    registry
        .set_signature(
            choice,
            hiraku_script::FunctionSignature {
                receiver: None,
                parameters: vec![choice_builder_lambda.clone()],
                variadic: None,
                result: ScriptType::Int,
                auto_bounds: Vec::new(),
            },
        )
        .expect("choice has a typed selection result");
    let choice_body_param = || {
        hiraku_script::NativeParamAuthoringMeta::from_rust_ident("options")
            .with_display_label("Options")
            .with_role("trailingBody")
    };
    registry
        .set_authoring_metadata(
            choice,
            hiraku_script::NativeAuthoringMeta::new()
                .with_display_label("Choice")
                .with_category("Choice")
                .with_role("trailingBody")
                .with_parameters(vec![choice_body_param()]),
        )
        .expect("choice authoring metadata");
    registry
        .add_overload_with_params(
            choice,
            hiraku_script::FunctionSignature {
                receiver: None,
                parameters: vec![ScriptType::TextTemplate, choice_builder_lambda],
                variadic: None,
                result: ScriptType::Int,
                auto_bounds: Vec::new(),
            },
            vec![
                hiraku_script::NativeParamAuthoringMeta::from_rust_ident("prompt")
                    .with_display_label("Prompt")
                    .with_subtype("markupText"),
                choice_body_param(),
            ],
        )
        .expect("choice(prompt) { ... } overload must register cleanly");
    let option = registry
        .register_selector_raw_fn(
            "ChoiceBuilder",
            "option",
            hiraku_script::NativeEffect::Control,
            async_capability_placeholder,
        )
        .expect("built-in `ChoiceBuilder.option` registration must be unique");
    let option_type = registry
        .manifest()
        .symbols()
        .find("OptionBuilder")
        .expect("option builder type is registered");
    registry.set_must_consume_type(
        "OptionBuilder",
        "unused `OptionBuilder`; attach a branch body `{ ... }` to register the choice option",
    );
    registry
        .set_signature(
            option,
            hiraku_script::FunctionSignature {
                receiver: Some(ScriptType::Named(builder_type)),
                parameters: vec![ScriptType::TextTemplate],
                variadic: None,
                result: ScriptType::Named(option_type),
                auto_bounds: Vec::new(),
            },
        )
        .expect("option signature must target its registered builtin");
    registry
        .set_authoring_metadata(
            option,
            hiraku_script::NativeAuthoringMeta::new()
                .with_display_label("Option")
                .with_fluent(hiraku_script::NativeFluentMeta {
                    group: Some("Choice".into()),
                    repeatable: true,
                    order: Some(10),
                })
                .with_parameters(vec![
                    hiraku_script::NativeParamAuthoringMeta::from_rust_ident("label")
                        .with_display_label("Label")
                        .with_subtype("markupText"),
                ]),
        )
        .expect("ChoiceBuilder.option authoring metadata");
    let commit_option = registry
        .register_raw_fn(
            "intrinsics.engine.commitChoiceOption",
            hiraku_script::NativeEffect::Control,
            async_capability_placeholder,
        )
        .expect("built-in `intrinsics.engine.commitChoiceOption` registration must be unique");
    registry
        .set_signature(
            commit_option,
            hiraku_script::FunctionSignature {
                receiver: None,
                parameters: vec![
                    ScriptType::Named(option_type),
                    ScriptType::Callable {
                        receiver: None,
                        parameters: Vec::new(),
                        result: Box::new(ScriptType::Unit),
                    },
                ],
                variadic: None,
                result: ScriptType::Unit,
                auto_bounds: Vec::new(),
            },
        )
        .expect("commitChoiceOption signature must target its registered builtin");
    registry
        .require_capability(commit_option, crate::script::stdlib::DIALOGUE_CAPABILITY)
        .expect("commitChoiceOption capability is valid");
    registry
}

pub(crate) struct StoryControlBuiltins {
    pub(crate) random_int: BuiltinId,
    pub(crate) enable_option: BuiltinId,
    pub(crate) option_parameters: BuiltinId,
    pub(crate) commit_option: BuiltinId,
    pub(crate) goto: BuiltinId,
    pub(crate) sequence: BuiltinId,
    pub(crate) parallel: BuiltinId,
    pub(crate) choice: BuiltinId,
    pub(crate) option: BuiltinId,
    pub(crate) open_ui: BuiltinId,
    pub(crate) mount_ui: BuiltinId,
    pub(crate) set_ui: BuiltinId,
    pub(crate) with_input: BuiltinId,
    pub(crate) with_click_skip: BuiltinId,
    pub(crate) with_role: BuiltinId,
    // Task await is distinct from nominal operation receivers.
    pub(crate) await_task: BuiltinId,
}

impl StoryControlBuiltins {
    fn new(manifest: &BuiltinManifest) -> Self {
        Self {
            random_int: manifest
                .resolve("randomInt")
                .expect("random API is registered"),
            enable_option: manifest
                .resolve("enable")
                .expect("option enable is registered"),
            option_parameters: manifest
                .resolve("params")
                .expect("option params is registered"),
            commit_option: manifest
                .resolve("intrinsics.engine.commitChoiceOption")
                .expect("commitChoiceOption is registered"),
            goto: manifest
                .resolve_selector("story", "goto")
                .expect("story.goto is registered"),
            sequence: manifest.resolve("seq").expect("seq builtin is registered"),
            parallel: manifest.resolve("par").expect("par builtin is registered"),
            choice: manifest
                .resolve("choice")
                .expect("choice builtin is registered"),
            option: manifest
                .resolve_selector("ChoiceBuilder", "option")
                .expect("ChoiceBuilder.option builtin is registered"),
            open_ui: manifest
                .resolve_selector("ui", "open")
                .expect("ui.open builtin is registered"),
            mount_ui: manifest
                .resolve_selector("ui", "mount")
                .expect("UI mount is registered"),
            set_ui: manifest
                .resolve_selector("ui", "set")
                .expect("UI binding is registered"),
            with_input: manifest
                .resolve_selector("story", "withInput")
                .expect("input scope is registered"),
            with_click_skip: manifest.resolve_selector("story", "withClickSkip").expect("click skip scope is registered"),
            with_role: manifest
                .resolve_selector("ui", "withRole")
                .expect("role scope is registered"),
            await_task: manifest
                .resolve("await")
                .expect("await builtin is registered"),
        }
    }
}

pub(crate) struct StoryHostSchema {
    pub(crate) registry: NativeRegistry<StoryHostContext>,
    pub(crate) controls: StoryControlBuiltins,
    pub(crate) role_codec: UiRoleCodec,
}

pub(crate) fn story_host_schema() -> &'static StoryHostSchema {
    static SCHEMA: std::sync::LazyLock<StoryHostSchema> = std::sync::LazyLock::new(|| {
        let registry = story_registry();
        let manifest = registry.manifest();
        StoryHostSchema {
            controls: StoryControlBuiltins::new(&manifest),
            role_codec: UiRoleCodec::from_manifest(&manifest).expect("UiRole native is registered"),
            registry,
        }
    });
    &SCHEMA
}
