//! Authoritative `hiraku_schema` data bundle (`ScriptDomain::Data`) for engine HSON
//! configuration documents (`settings.hson` and `*.char.hson`).
//!
//! Every enum variant, semantic field default, sibling condition, and numeric runtime
//! contract mirrors the real engine loaders in `crate::vfs::settings`,
//! `crate::character`, and `crate::toon::config`.

use hiraku_schema::{
    AssetKind, ColorEncoding, ConditionExpr, EmptyContainerPolicy, EnumSchema, EnumSchemaRef,
    EnumVariantSchema, NumericContract, NumericLiteral, NumericPolicy, NumericRange,
    PluginSchemaBundle, PreviewCapability, PropertyLiteral, PropertySchema, PropertySubType,
    PropertyUnit, RecordSemantics, ScalarKind, ScriptDomain, StructFieldSchema, StructSchema,
    StructSchemaRef, UiMeta, UnionMemberSchema, ValueDomain,
};

/// Resolves the authoritative root [`StructSchemaRef`] for an engine `.hson` configuration path.
pub fn hson_document_root_schema(path: &str) -> Option<StructSchemaRef> {
    let file_name = path.rsplit('/').next().unwrap_or(path);
    if file_name == "settings.hson" {
        Some(StructSchemaRef::from("ProjectSettings"))
    } else if file_name.ends_with(".char.hson") {
        Some(StructSchemaRef::from("CharacterDefinition"))
    } else {
        None
    }
}

/// Builds the complete `ScriptDomain::Data` [`PluginSchemaBundle`] covering `settings.hson`
/// (`ProjectSettings`, `RenderingSettings`, `BlendSpace`, `TonemappingMode`, etc.) and
/// `*.char.hson` (`CharacterDefinition`, `CharacterKind`, `ToonConfig`, etc.).
pub fn data_schema_bundle() -> PluginSchemaBundle {
    let mut bundle = PluginSchemaBundle::new("hiraku.engine.data", env!("CARGO_PKG_VERSION"));

    register_settings_enums(&mut bundle);
    register_character_enums(&mut bundle);
    register_settings_structs(&mut bundle);
    register_character_structs(&mut bundle);

    bundle
}

fn unit_variant(name: &str, label: &str, doc: Option<&str>) -> EnumVariantSchema {
    EnumVariantSchema {
        name: name.to_owned(),
        label: label.to_owned(),
        doc: doc.map(str::to_owned),
        payload: Vec::new(),
    }
}

fn insert_enum(
    bundle: &mut PluginSchemaBundle,
    name: &str,
    module: &str,
    doc: &str,
    variants: Vec<EnumVariantSchema>,
) {
    let id = EnumSchemaRef::from(name);
    bundle.enums.insert(
        id.clone(),
        EnumSchema {
            id,
            public_name: name.to_owned(),
            domain: ScriptDomain::Data,
            module: Some(module.to_owned()),
            doc: Some(doc.to_owned()),
            variants,
        },
    );
}

fn insert_struct(
    bundle: &mut PluginSchemaBundle,
    name: &str,
    module: &str,
    doc: &str,
    semantics: RecordSemantics,
    empty_container_policy: EmptyContainerPolicy,
    fields: Vec<StructFieldSchema>,
) {
    let id = StructSchemaRef::from(name);
    bundle.structs.insert(
        id.clone(),
        StructSchema {
            id,
            public_name: name.to_owned(),
            domain: ScriptDomain::Data,
            module: Some(module.to_owned()),
            doc: Some(doc.to_owned()),
            semantics,
            empty_container_policy,
            fields,
        },
    );
}

fn prop_with_meta(
    id: &str,
    label: &str,
    section: Option<&str>,
    order: i32,
    tooltip: Option<&str>,
    domain: ValueDomain,
) -> PropertySchema {
    PropertySchema {
        id: id.to_owned(),
        domain,
        subtype: PropertySubType::None,
        numeric: None,
        empty_container_policy: EmptyContainerPolicy::Preserve,
        meta: UiMeta {
            label: label.to_owned(),
            section: section.map(str::to_owned),
            tooltip: tooltip.map(str::to_owned),
            order,
            preview: PreviewCapability::DebouncedReload,
            ..UiMeta::default()
        },
    }
}

fn field(
    name: &str,
    property: PropertySchema,
    required: bool,
    default_const: Option<PropertyLiteral>,
) -> StructFieldSchema {
    StructFieldSchema {
        name: name.to_owned(),
        property,
        required,
        default_const,
    }
}

fn min_bounded_float_policy(
    hard_min: f64,
    hard_max: f64,
    soft_min: f64,
    soft_max: f64,
    step: f64,
    precision: u8,
    unit: PropertyUnit,
    contract_min: f64,
) -> NumericPolicy {
    NumericPolicy::with_contract(
        NumericRange {
            soft_min: Some(soft_min),
            soft_max: Some(soft_max),
            hard_min: Some(hard_min),
            hard_max: Some(hard_max),
            step,
            precision: Some(precision),
            unit,
        },
        NumericContract {
            min: Some(contract_min),
            max: None,
            allow_nan: false,
        },
    )
}

fn bounded_float_policy(
    hard_min: f64,
    hard_max: f64,
    soft_min: f64,
    soft_max: f64,
    step: f64,
    precision: u8,
    unit: PropertyUnit,
    contract_min: f64,
    contract_max: f64,
) -> NumericPolicy {
    NumericPolicy::with_contract(
        NumericRange {
            soft_min: Some(soft_min),
            soft_max: Some(soft_max),
            hard_min: Some(hard_min),
            hard_max: Some(hard_max),
            step,
            precision: Some(precision),
            unit,
        },
        NumericContract::bounded(contract_min, contract_max),
    )
}

fn bounded_int_policy(
    hard_min: f64,
    hard_max: f64,
    soft_min: f64,
    soft_max: f64,
    step: f64,
    unit: PropertyUnit,
    contract_min: f64,
    contract_max: f64,
) -> NumericPolicy {
    NumericPolicy::with_contract(
        NumericRange {
            soft_min: Some(soft_min),
            soft_max: Some(soft_max),
            hard_min: Some(hard_min),
            hard_max: Some(hard_max),
            step,
            precision: Some(0),
            unit,
        },
        NumericContract::bounded(contract_min, contract_max),
    )
}

fn register_settings_enums(bundle: &mut PluginSchemaBundle) {
    insert_enum(
        bundle,
        "BlendSpace",
        "settings",
        "Project-wide 2D and UI alpha compositing color space declared via `blendSpace` in `settings.hson`.",
        vec![
            unit_variant(
                "linear",
                "Linear",
                Some("Physical linear-light alpha compositing (default)."),
            ),
            unit_variant(
                "srgb",
                "sRGB",
                Some("Direct gamma/sRGB-space alpha compositing for traditional 2D artwork."),
            ),
        ],
    );

    insert_enum(
        bundle,
        "TonemappingMode",
        "settings",
        "Tonemapping operator applied to 3D stage and 3D glTF actor cameras.",
        vec![
            unit_variant("none", "None", Some("No tonemapping curve (default for SDR).")),
            unit_variant("agx", "AgX", Some("AgX filmic display transform.")),
            unit_variant("tonyMcMapface", "Tony McMapface", Some("Tony McMapface HDR display transform.")),
            unit_variant("acesFitted", "ACES Fitted", Some("Stephen Hill ACES fitted curve.")),
            unit_variant("blenderFilmic", "Blender Filmic", Some("Blender Filmic display transform.")),
            unit_variant("reinhard", "Reinhard", Some("Per-channel Reinhard operator.")),
            unit_variant("reinhardLuminance", "Reinhard Luminance", Some("Luminance-preserving Reinhard operator.")),
            unit_variant(
                "somewhatBoringDisplayTransform",
                "Somewhat Boring Display Transform",
                Some("Neutral desaturating highlight roll-off."),
            ),
        ],
    );
}

fn register_character_enums(bundle: &mut PluginSchemaBundle) {
    insert_enum(
        bundle,
        "CharacterKind",
        "character",
        "Runtime presentation mode for a `.char.hson` character asset.",
        vec![
            unit_variant("layered2d", "Layered 2D", Some("Composable 2D sprite parts, slots, and expressions (default).")),
            unit_variant("video", "Video", Some("Streaming alpha-video character clips and transitions.")),
            unit_variant("gltf", "3D glTF", Some("3D `.glb`/`.gltf` skeletal and morph-target character.")),
        ],
    );

    insert_enum(
        bundle,
        "CharacterBlendMode",
        "character",
        "Compositing blend mode for a 2D character part layer.",
        vec![
            unit_variant("normal", "Normal", Some("Standard premultiplied alpha-over blending.")),
            unit_variant("multiply", "Multiply", Some("Multiplicative shadow/tint layer blending.")),
        ],
    );

    insert_enum(
        bundle,
        "CharacterMaskKind",
        "character",
        "Stencil/alpha mask role for a 2D character part layer.",
        vec![
            unit_variant("write", "Write", Some("Writes into the mask reference buffer.")),
            unit_variant("read", "Read", Some("Clips against the mask reference buffer.")),
        ],
    );

    insert_enum(
        bundle,
        "CharacterMaskCoverage",
        "character",
        "Edge coverage mode for a 2D character part mask.",
        vec![
            unit_variant("stencil", "Stencil", Some("Binary alpha threshold stencil test.")),
            unit_variant("alpha", "Alpha", Some("Soft alpha coverage preserving feathered edges.")),
        ],
    );

    insert_enum(
        bundle,
        "AlphaLayout",
        "character",
        "Alpha channel packing layout for video character motions.",
        vec![
            unit_variant("straight", "Straight", Some("Native RGBA video stream with embedded alpha.")),
            unit_variant("packedRight", "Packed Right", Some("RGB on the left half, luma alpha matte on the right half.")),
            unit_variant("packedBottom", "Packed Bottom", Some("RGB on the top half, luma alpha matte on the bottom half.")),
        ],
    );

    insert_enum(
        bundle,
        "GltfShadingPreset",
        "character",
        "Shading preset shorthand for 3D glTF characters.",
        vec![
            unit_variant("pbr", "PBR", Some("Physically based metallic-roughness shading (default).")),
            unit_variant("toon", "Toon / Cel", Some("Built-in anime cel/toon shading with default parameters.")),
        ],
    );
}

fn register_settings_structs(bundle: &mut PluginSchemaBundle) {
    // 1. RenderingSettings
    let hdr_prop = prop_with_meta(
        "hdr",
        "HDR Rendering",
        Some("Rendering"),
        10,
        Some("Enable Rgba16Float HDR offscreen rendering on 3D stage and 3D actor cameras."),
        ValueDomain::Bool,
    );
    let mut tonemapping_prop = prop_with_meta(
        "tonemapping",
        "Tonemapping",
        Some("Rendering"),
        12,
        Some("Filmic tonemapping operator applied on 3D stage and 3D actor cameras."),
        ValueDomain::Enum(EnumSchemaRef::from("TonemappingMode")),
    );
    tonemapping_prop.meta.active_when = Some(ConditionExpr::Eq(
        "../hdr".into(),
        PropertyLiteral::bool(true),
    ));
    let deband_prop = prop_with_meta(
        "debandDither",
        "Deband Dither",
        Some("Rendering"),
        14,
        Some("Optional deband dithering override (defaults to enabled whenever tonemapping is active)."),
        ValueDomain::Optional(Box::new(PropertySchema::new("debandDitherValue", ValueDomain::Bool))),
    );
    insert_struct(
        bundle,
        "RenderingSettings",
        "settings",
        "Project-wide 3D HDR and tonemapping settings under `rendering` in `settings.hson`.",
        RecordSemantics::Complete,
        EmptyContainerPolicy::PruneIfEquivalentToAbsent,
        vec![
            field("hdr", hdr_prop, false, Some(PropertyLiteral::bool(false))),
            field(
                "tonemapping",
                tonemapping_prop,
                false,
                Some(PropertyLiteral::unit_enum("none")),
            ),
            field("debandDither", deband_prop, false, None),
        ],
    );

    // 2. BootSettings
    let mut boot_startup = prop_with_meta(
        "startup",
        "Startup Script",
        Some("Boot"),
        10,
        Some("Entry `.hks` story script executed when the project boots."),
        ValueDomain::String,
    );
    boot_startup.subtype = PropertySubType::AssetPath(AssetKind::Script);
    insert_struct(
        bundle,
        "BootSettings",
        "settings",
        "Boot configuration block under `boot` in `settings.hson`.",
        RecordSemantics::Complete,
        EmptyContainerPolicy::PruneIfEquivalentToAbsent,
        vec![field("startup", boot_startup, false, None)],
    );

    // 3. FontsSettings
    let mut font_path = prop_with_meta(
        "path",
        "Primary Font",
        Some("Typography"),
        10,
        Some("Default font asset virtual path."),
        ValueDomain::String,
    );
    font_path.subtype = PropertySubType::AssetPath(AssetKind::Font);
    insert_struct(
        bundle,
        "FontsSettings",
        "settings",
        "Default font configuration under `fonts` in `settings.hson`.",
        RecordSemantics::Complete,
        EmptyContainerPolicy::PruneIfEquivalentToAbsent,
        vec![field("path", font_path, false, None)],
    );

    // 4. PrinterSettings
    let clear_on_advance = prop_with_meta(
        "clearOnAdvance",
        "Clear On Advance",
        Some("Dialogue"),
        10,
        Some("Clear previous dialogue text automatically on line advance."),
        ValueDomain::Bool,
    );
    let mut hide_duration_ms = prop_with_meta(
        "hideDurationMs",
        "Hide Duration (ms)",
        Some("Dialogue"),
        12,
        Some("Default printer fade-out duration in milliseconds."),
        ValueDomain::Int,
    );
    hide_duration_ms.numeric = Some(bounded_int_policy(
        0.0,
        60_000.0,
        0.0,
        2_000.0,
        10.0,
        PropertyUnit::Milliseconds,
        0.0,
        f64::from(u32::MAX),
    ));
    insert_struct(
        bundle,
        "PrinterSettings",
        "settings",
        "Dialogue text printer defaults under `printer` in `settings.hson`.",
        RecordSemantics::Complete,
        EmptyContainerPolicy::PruneIfEquivalentToAbsent,
        vec![
            field(
                "clearOnAdvance",
                clear_on_advance,
                false,
                Some(PropertyLiteral::bool(false)),
            ),
            field(
                "hideDurationMs",
                hide_duration_ms,
                false,
                Some(PropertyLiteral::int(0)),
            ),
        ],
    );

    // 5. GamepadNavigationSettings
    let nintendo_east = prop_with_meta(
        "nintendoConfirmEast",
        "Nintendo East Confirm",
        Some("Input"),
        10,
        Some("Use East face button (A on Nintendo layouts) as confirm."),
        ValueDomain::Bool,
    );
    let lt_confirms = prop_with_meta(
        "leftTriggerConfirms",
        "Left Trigger Confirms",
        Some("Input"),
        12,
        Some("Allow the left trigger to advance dialogue and confirm selections."),
        ValueDomain::Bool,
    );
    let mut stick_threshold = prop_with_meta(
        "stickThreshold",
        "Stick Threshold",
        Some("Input"),
        14,
        Some("Analog stick deflection threshold in (0.0, 1.0]."),
        ValueDomain::Float,
    );
    stick_threshold.subtype = PropertySubType::Factor;
    stick_threshold.numeric = Some(bounded_float_policy(
        0.01,
        1.0,
        0.1,
        1.0,
        0.01,
        2,
        PropertyUnit::None,
        1e-6,
        1.0,
    ));
    let mut repeat_interval = prop_with_meta(
        "repeatIntervalMs",
        "Repeat Interval (ms)",
        Some("Input"),
        16,
        Some("Directional navigation repeat interval in milliseconds (> 0)."),
        ValueDomain::Int,
    );
    repeat_interval.numeric = Some(bounded_int_policy(
        1.0,
        5_000.0,
        20.0,
        500.0,
        5.0,
        PropertyUnit::Milliseconds,
        1.0,
        f64::from(u32::MAX),
    ));
    insert_struct(
        bundle,
        "GamepadNavigationSettings",
        "settings",
        "Detailed gamepad UI focus navigation parameters.",
        RecordSemantics::Complete,
        EmptyContainerPolicy::Preserve,
        vec![
            field(
                "nintendoConfirmEast",
                nintendo_east,
                false,
                Some(PropertyLiteral::bool(false)),
            ),
            field(
                "leftTriggerConfirms",
                lt_confirms,
                false,
                Some(PropertyLiteral::bool(false)),
            ),
            field(
                "stickThreshold",
                stick_threshold,
                false,
                Some(PropertyLiteral::float(0.95)),
            ),
            field(
                "repeatIntervalMs",
                repeat_interval,
                false,
                Some(PropertyLiteral::int(70)),
            ),
        ],
    );

    // 6. LanguageSettings & LocalizationSettings
    let lang_id = prop_with_meta(
        "id",
        "Language ID",
        None,
        10,
        Some("BCP-47 or project locale tag matching translation catalog columns (e.g. `ja`, `en`, `zh-CN`)."),
        ValueDomain::String,
    );
    let lang_name = prop_with_meta(
        "name",
        "Display Name",
        None,
        12,
        Some("Human-readable language name shown in settings UI."),
        ValueDomain::String,
    );
    let lang_fallback = prop_with_meta(
        "fallback",
        "Fallback Language",
        None,
        14,
        Some("Optional fallback language ID when a line has no translation in this locale."),
        ValueDomain::Optional(Box::new(PropertySchema::new("fallbackId", ValueDomain::String))),
    );
    insert_struct(
        bundle,
        "LanguageSettings",
        "settings",
        "One selectable language entry in `localization.languages`.",
        RecordSemantics::Complete,
        EmptyContainerPolicy::Preserve,
        vec![
            field("id", lang_id, true, None),
            field("name", lang_name, true, None),
            field("fallback", lang_fallback, false, None),
        ],
    );

    let loc_original = prop_with_meta(
        "original",
        "Original Language",
        Some("Localization"),
        10,
        Some("Locale ID in which `.hks` scripts are authored directly."),
        ValueDomain::String,
    );
    let loc_languages = prop_with_meta(
        "languages",
        "Languages",
        Some("Localization"),
        12,
        Some("Declared project languages including the original script language."),
        ValueDomain::List {
            item: Box::new(PropertySchema::new(
                "language",
                ValueDomain::Struct(StructSchemaRef::from("LanguageSettings")),
            )),
            min_len: Some(1),
            max_len: None,
        },
    );
    insert_struct(
        bundle,
        "LocalizationSettings",
        "settings",
        "Localization configuration under `localization` in `settings.hson`.",
        RecordSemantics::Complete,
        EmptyContainerPolicy::Preserve,
        vec![
            field("original", loc_original, true, None),
            field("languages", loc_languages, true, None),
        ],
    );

    // 7. Root ProjectSettings (`settings.hson`)
    let proj_name = prop_with_meta(
        "name",
        "Project Name",
        Some("Project"),
        10,
        Some("Window and launcher display title for the project."),
        ValueDomain::String,
    );
    let proj_id = prop_with_meta(
        "id",
        "Project ID",
        Some("Project"),
        12,
        Some("Stable save-storage and package identifier."),
        ValueDomain::String,
    );
    let mut proj_icon = prop_with_meta(
        "icon",
        "Window Icon",
        Some("Project"),
        14,
        Some("Virtual path to the application icon texture."),
        ValueDomain::String,
    );
    proj_icon.subtype = PropertySubType::AssetPath(AssetKind::Texture);

    let mut canvas_size = prop_with_meta(
        "canvasSize",
        "Canvas Size",
        Some("Display"),
        20,
        Some("Logical reference resolution `(width, height)` in pixels."),
        ValueDomain::VecN {
            dim: 2,
            scalar: ScalarKind::UInt,
        },
    );
    canvas_size.subtype = PropertySubType::Vec2Size;
    canvas_size.numeric = Some(bounded_int_policy(
        1.0,
        16_384.0,
        320.0,
        7_680.0,
        1.0,
        PropertyUnit::Pixels,
        1.0,
        f64::from(u32::MAX),
    ));

    let blend_space = prop_with_meta(
        "blendSpace",
        "Blend Space",
        Some("Rendering"),
        30,
        Some("2D and UI alpha compositing color space (`.linear` default or `.srgb`)."),
        ValueDomain::Enum(EnumSchemaRef::from("BlendSpace")),
    );
    let mut rendering = prop_with_meta(
        "rendering",
        "3D Rendering",
        Some("Rendering"),
        32,
        Some("3D camera HDR and tonemapping configuration."),
        ValueDomain::Struct(StructSchemaRef::from("RenderingSettings")),
    );
    rendering.empty_container_policy = EmptyContainerPolicy::PruneIfEquivalentToAbsent;

    let mut startup = prop_with_meta(
        "startup",
        "Startup Script",
        Some("Boot"),
        40,
        Some("Top-level startup `.hks` script virtual path."),
        ValueDomain::String,
    );
    startup.subtype = PropertySubType::AssetPath(AssetKind::Script);
    let mut boot = prop_with_meta(
        "boot",
        "Boot Section",
        Some("Boot"),
        42,
        Some("Structured boot section (`boot.startup`)."),
        ValueDomain::Struct(StructSchemaRef::from("BootSettings")),
    );
    boot.empty_container_policy = EmptyContainerPolicy::PruneIfEquivalentToAbsent;

    let keyboard_focus = prop_with_meta(
        "keyboardFocus",
        "Keyboard Focus",
        Some("Input"),
        50,
        Some("Enable keyboard arrow/tab UI focus traversal."),
        ValueDomain::Bool,
    );
    let gamepad_nav = prop_with_meta(
        "gamepadNavigation",
        "Gamepad Navigation",
        Some("Input"),
        52,
        Some("Enable gamepad UI navigation (`true`/`false` or detailed settings object)."),
        ValueDomain::Union {
            members: vec![
                UnionMemberSchema {
                    member_id: "enabled".into(),
                    label: "Toggle".into(),
                    schema: PropertySchema::new("enabled", ValueDomain::Bool),
                },
                UnionMemberSchema {
                    member_id: "config".into(),
                    label: "Custom Settings".into(),
                    schema: PropertySchema::new(
                        "config",
                        ValueDomain::Struct(StructSchemaRef::from("GamepadNavigationSettings")),
                    ),
                },
            ],
        },
    );

    let mut printer = prop_with_meta(
        "printer",
        "Printer",
        Some("Dialogue"),
        60,
        Some("Dialogue text printer behavior."),
        ValueDomain::Struct(StructSchemaRef::from("PrinterSettings")),
    );
    printer.empty_container_policy = EmptyContainerPolicy::PruneIfEquivalentToAbsent;

    let mut fonts = prop_with_meta(
        "fonts",
        "Fonts",
        Some("Typography"),
        70,
        Some("Project typography settings."),
        ValueDomain::Struct(StructSchemaRef::from("FontsSettings")),
    );
    fonts.empty_container_policy = EmptyContainerPolicy::PruneIfEquivalentToAbsent;

    let localization = prop_with_meta(
        "localization",
        "Localization",
        Some("Localization"),
        80,
        Some("Multi-language translation and fallback configuration."),
        ValueDomain::Optional(Box::new(PropertySchema::new(
            "localizationValue",
            ValueDomain::Struct(StructSchemaRef::from("LocalizationSettings")),
        ))),
    );

    let mut user_prefs = prop_with_meta(
        "userPreferences",
        "User Preferences",
        Some("Preferences"),
        90,
        Some("Custom default user preference key-value map."),
        ValueDomain::Map {
            key_subtype: PropertySubType::None,
            value: Box::new(PropertySchema::new("prefValue", ValueDomain::String)),
        },
    );
    user_prefs.empty_container_policy = EmptyContainerPolicy::PruneIfEquivalentToAbsent;

    let mut settings_fields = vec![
        field("name", proj_name, false, None),
        field("id", proj_id, false, None),
        field("icon", proj_icon, false, None),
        field(
            "canvasSize",
            canvas_size,
            false,
            Some(PropertyLiteral::Vector(vec![
                NumericLiteral::UInt(1920),
                NumericLiteral::UInt(1080),
            ])),
        ),
        field(
            "blendSpace",
            blend_space,
            false,
            Some(PropertyLiteral::unit_enum("linear")),
        ),
        field("rendering", rendering, false, None),
        field("startup", startup, false, None),
        field("boot", boot, false, None),
        field(
            "keyboardFocus",
            keyboard_focus,
            false,
            Some(PropertyLiteral::bool(false)),
        ),
        field(
            "gamepadNavigation",
            gamepad_nav,
            false,
            Some(PropertyLiteral::bool(false)),
        ),
        field("printer", printer, false, None),
        field("fonts", fonts, false, None),
        field("localization", localization, false, None),
        field("userPreferences", user_prefs, false, None),
    ];

    for (idx, (dir_key, dir_label, default_dir)) in [
        ("texturesDir", "Textures Directory", "textures"),
        ("charactersDir", "Characters Directory", "characters"),
        ("bgmDir", "BGM Directory", "bgm"),
        ("soundeffectsDir", "SFX Directory", "soundeffects"),
        ("voiceDir", "Voice Directory", "voice"),
        ("moviesDir", "Movies Directory", "movies"),
        ("effectsDir", "Effects Directory", "effects"),
        ("resRoot", "Resource Root", "."),
    ]
    .into_iter()
    .enumerate()
    {
        let prop = prop_with_meta(
            dir_key,
            dir_label,
            Some("Directories"),
            100 + (idx as i32) * 2,
            None,
            ValueDomain::String,
        );
        settings_fields.push(field(
            dir_key,
            prop,
            false,
            Some(PropertyLiteral::string(default_dir)),
        ));
    }

    insert_struct(
        bundle,
        "ProjectSettings",
        "settings",
        "Root project settings document (`settings.hson`).",
        RecordSemantics::Complete,
        EmptyContainerPolicy::Preserve,
        settings_fields,
    );
}

fn srgb_float01_color_prop(
    id: &str,
    label: &str,
    section: Option<&str>,
    order: i32,
    alpha: bool,
) -> PropertySchema {
    let mut prop = prop_with_meta(id, label, section, order, None, ValueDomain::Color);
    prop.subtype = PropertySubType::ColorSrgb {
        alpha,
        encoding: ColorEncoding::Float01,
    };
    prop.numeric = Some(bounded_float_policy(
        0.0,
        1.0,
        0.0,
        1.0,
        0.01,
        2,
        PropertyUnit::None,
        0.0,
        1.0,
    ));
    prop
}

fn register_character_structs(bundle: &mut PluginSchemaBundle) {
    // 1. CharacterMaskDefinition
    let mask_kind = prop_with_meta(
        "kind",
        "Mask Kind",
        None,
        10,
        None,
        ValueDomain::Enum(EnumSchemaRef::from("CharacterMaskKind")),
    );
    let mut mask_ref = prop_with_meta("ref", "Reference ID", None, 12, None, ValueDomain::Int);
    mask_ref.numeric = Some(bounded_int_policy(
        0.0,
        255.0,
        0.0,
        16.0,
        1.0,
        PropertyUnit::None,
        0.0,
        255.0,
    ));
    let mask_visible = prop_with_meta("visible", "Visible", None, 14, None, ValueDomain::Bool);
    let mask_coverage = prop_with_meta(
        "coverage",
        "Coverage",
        None,
        16,
        None,
        ValueDomain::Enum(EnumSchemaRef::from("CharacterMaskCoverage")),
    );
    insert_struct(
        bundle,
        "CharacterMaskDefinition",
        "character",
        "Stencil or soft-alpha mask settings on a 2D character part.",
        RecordSemantics::Complete,
        EmptyContainerPolicy::Preserve,
        vec![
            field("kind", mask_kind, true, Some(PropertyLiteral::unit_enum("write"))),
            field("ref", mask_ref, false, Some(PropertyLiteral::int(1))),
            field("visible", mask_visible, false, Some(PropertyLiteral::bool(true))),
            field(
                "coverage",
                mask_coverage,
                false,
                Some(PropertyLiteral::unit_enum("stencil")),
            ),
        ],
    );

    // 2. CharacterPartDefinition
    let mut part_path = prop_with_meta("path", "Image Path", None, 10, None, ValueDomain::String);
    part_path.subtype = PropertySubType::AssetPath(AssetKind::Texture);
    let mut part_tex = prop_with_meta("texture", "Texture ID", None, 11, None, ValueDomain::String);
    part_tex.subtype = PropertySubType::AssetPath(AssetKind::Texture);
    let part_slot = prop_with_meta(
        "slot",
        "Slot",
        None,
        12,
        None,
        ValueDomain::Optional(Box::new(PropertySchema::new("slotName", ValueDomain::String))),
    );
    let part_pack = prop_with_meta("packSource", "Pack Into Atlas", None, 14, None, ValueDomain::Bool);
    let mut part_offset = prop_with_meta(
        "offset",
        "Offset",
        None,
        16,
        None,
        ValueDomain::VecN {
            dim: 2,
            scalar: ScalarKind::Float,
        },
    );
    part_offset.subtype = PropertySubType::Vec2Position;
    let part_layer = prop_with_meta("layer", "Layer Order", None, 18, None, ValueDomain::Float);
    let mut part_rect_inner = PropertySchema::new(
        "rectBounds",
        ValueDomain::VecN {
            dim: 4,
            scalar: ScalarKind::Float,
        },
    );
    part_rect_inner.subtype = PropertySubType::RectEdges4;
    let part_rect = prop_with_meta(
        "rect",
        "Atlas Sub-Rect",
        None,
        20,
        None,
        ValueDomain::Optional(Box::new(part_rect_inner)),
    );
    let part_mask = prop_with_meta(
        "mask",
        "Mask",
        None,
        22,
        None,
        ValueDomain::Optional(Box::new(PropertySchema::new(
            "maskDef",
            ValueDomain::Struct(StructSchemaRef::from("CharacterMaskDefinition")),
        ))),
    );
    let part_blend = prop_with_meta(
        "blend",
        "Blend Mode",
        None,
        24,
        None,
        ValueDomain::Enum(EnumSchemaRef::from("CharacterBlendMode")),
    );
    let mut part_color = prop_with_meta("color", "Tint Color", None, 26, None, ValueDomain::Color);
    part_color.subtype = PropertySubType::ColorSrgb {
        alpha: true,
        encoding: ColorEncoding::Byte255,
    };
    part_color.numeric = Some(bounded_int_policy(
        0.0,
        255.0,
        0.0,
        255.0,
        1.0,
        PropertyUnit::None,
        0.0,
        255.0,
    ));
    insert_struct(
        bundle,
        "CharacterPartDefinition",
        "character",
        "One layered 2D sprite part inside a `.char.hson` character descriptor.",
        RecordSemantics::Complete,
        EmptyContainerPolicy::Preserve,
        vec![
            field("path", part_path, false, None),
            field("texture", part_tex, false, None),
            field("slot", part_slot, false, None),
            field("packSource", part_pack, false, Some(PropertyLiteral::bool(true))),
            field(
                "offset",
                part_offset,
                false,
                Some(PropertyLiteral::Vector(vec![
                    NumericLiteral::Float(0.0),
                    NumericLiteral::Float(0.0),
                ])),
            ),
            field("layer", part_layer, false, Some(PropertyLiteral::float(0.0))),
            field("rect", part_rect, false, None),
            field("mask", part_mask, false, None),
            field("blend", part_blend, false, Some(PropertyLiteral::unit_enum("normal"))),
            field(
                "color",
                part_color,
                false,
                Some(PropertyLiteral::Vector(vec![
                    NumericLiteral::Int(255),
                    NumericLiteral::Int(255),
                    NumericLiteral::Int(255),
                    NumericLiteral::Int(255),
                ])),
            ),
        ],
    );

    // 3. CharacterExpressionDefinition
    insert_struct(
        bundle,
        "CharacterExpressionDefinition",
        "character",
        "Composite or slot-scoped 2D expression preset.",
        RecordSemantics::Complete,
        EmptyContainerPolicy::Preserve,
        vec![
            field(
                "slot",
                prop_with_meta(
                    "slot",
                    "Slot",
                    None,
                    10,
                    None,
                    ValueDomain::Optional(Box::new(PropertySchema::new("slotName", ValueDomain::String))),
                ),
                false,
                None,
            ),
            field(
                "parts",
                prop_with_meta(
                    "parts",
                    "Parts",
                    None,
                    12,
                    None,
                    ValueDomain::List {
                        item: Box::new(PropertySchema::new("partId", ValueDomain::String)),
                        min_len: None,
                        max_len: None,
                    },
                ),
                false,
                None,
            ),
            field(
                "expressions",
                prop_with_meta(
                    "expressions",
                    "Included Expressions",
                    None,
                    14,
                    None,
                    ValueDomain::List {
                        item: Box::new(PropertySchema::new("exprId", ValueDomain::String)),
                        min_len: None,
                        max_len: None,
                    },
                ),
                false,
                None,
            ),
        ],
    );

    // 4. CharacterMotionDefinition
    let mut motion_speed = prop_with_meta("speed", "Playback Speed", None, 14, None, ValueDomain::Float);
    motion_speed.subtype = PropertySubType::Multiplier;
    motion_speed.numeric = Some(min_bounded_float_policy(
        0.01,
        16.0,
        0.25,
        4.0,
        0.05,
        2,
        PropertyUnit::Multiplier,
        0.0001,
    ));
    let mut motion_fps = prop_with_meta("fps", "Frame Rate (FPS)", None, 18, None, ValueDomain::Float);
    motion_fps.numeric = Some(min_bounded_float_policy(
        0.1,
        240.0,
        1.0,
        60.0,
        1.0,
        1,
        PropertyUnit::None,
        0.0001,
    ));
    insert_struct(
        bundle,
        "CharacterMotionDefinition",
        "character",
        "Character motion clip or procedural/frame animation definition.",
        RecordSemantics::Complete,
        EmptyContainerPolicy::Preserve,
        vec![
            field(
                "clip",
                prop_with_meta("clip", "Clip / Preset", None, 10, None, ValueDomain::String),
                false,
                None,
            ),
            field(
                "looped",
                prop_with_meta("looped", "Looped", None, 12, None, ValueDomain::Bool),
                false,
                Some(PropertyLiteral::bool(true)),
            ),
            field("speed", motion_speed, false, Some(PropertyLiteral::float(1.0))),
            field(
                "frames",
                prop_with_meta(
                    "frames",
                    "Pose Frames",
                    None,
                    16,
                    None,
                    ValueDomain::List {
                        item: Box::new(PropertySchema::new("framePose", ValueDomain::String)),
                        min_len: None,
                        max_len: None,
                    },
                ),
                false,
                None,
            ),
            field("fps", motion_fps, false, Some(PropertyLiteral::float(12.0))),
            field(
                "layout",
                prop_with_meta(
                    "layout",
                    "Alpha Layout",
                    None,
                    20,
                    None,
                    ValueDomain::Optional(Box::new(PropertySchema::new(
                        "alphaLayout",
                        ValueDomain::Enum(EnumSchemaRef::from("AlphaLayout")),
                    ))),
                ),
                false,
                None,
            ),
        ],
    );

    // 5. CharacterTransitionRule
    let mut entry_fade_inner = PropertySchema::new("entryFadeValue", ValueDomain::Float);
    entry_fade_inner.numeric = Some(bounded_float_policy(
        0.0,
        60_000.0,
        0.0,
        2_000.0,
        10.0,
        0,
        PropertyUnit::Milliseconds,
        0.0,
        3_600_000.0,
    ));
    let mut exit_fade_inner = entry_fade_inner.clone();
    exit_fade_inner.id = "exitFadeValue".into();
    insert_struct(
        bundle,
        "CharacterTransitionRule",
        "character",
        "Data-driven transition clip rule when switching from motion `from` to `to`.",
        RecordSemantics::Complete,
        EmptyContainerPolicy::Preserve,
        vec![
            field("from", prop_with_meta("from", "From Motion", None, 10, None, ValueDomain::String), true, None),
            field("to", prop_with_meta("to", "To Motion", None, 12, None, ValueDomain::String), true, None),
            field("clip", prop_with_meta("clip", "Transition Clip", None, 14, None, ValueDomain::String), true, None),
            field(
                "entryFadeMs",
                prop_with_meta("entryFadeMs", "Entry Fade (ms)", None, 16, None, ValueDomain::Optional(Box::new(entry_fade_inner))),
                false,
                None,
            ),
            field(
                "exitFadeMs",
                prop_with_meta("exitFadeMs", "Exit Fade (ms)", None, 18, None, ValueDomain::Optional(Box::new(exit_fade_inner))),
                false,
                None,
            ),
        ],
    );

    // 6. CharacterPoseDefinition (Video & glTF poses)
    let mut morph_weight = PropertySchema::new("weight", ValueDomain::Float);
    morph_weight.subtype = PropertySubType::Factor;
    morph_weight.numeric = Some(bounded_float_policy(
        0.0,
        1.0,
        0.0,
        1.0,
        0.01,
        2,
        PropertyUnit::None,
        -10.0,
        10.0,
    ));
    insert_struct(
        bundle,
        "CharacterPoseDefinition",
        "character",
        "Pose override entry for video or 3D glTF characters (morph weights and node visibility).",
        RecordSemantics::Complete,
        EmptyContainerPolicy::Preserve,
        vec![
            field(
                "slot",
                prop_with_meta(
                    "slot",
                    "Slot",
                    None,
                    10,
                    None,
                    ValueDomain::Optional(Box::new(PropertySchema::new("slotName", ValueDomain::String))),
                ),
                false,
                None,
            ),
            field(
                "clip",
                prop_with_meta(
                    "clip",
                    "Video Clip",
                    None,
                    12,
                    None,
                    ValueDomain::Optional(Box::new(PropertySchema::new("clipPath", ValueDomain::String))),
                ),
                false,
                None,
            ),
            field(
                "motion",
                prop_with_meta(
                    "motion",
                    "Motion ID",
                    None,
                    14,
                    None,
                    ValueDomain::Optional(Box::new(PropertySchema::new("motionId", ValueDomain::String))),
                ),
                false,
                None,
            ),
            field(
                "morphs",
                prop_with_meta(
                    "morphs",
                    "Morph Targets",
                    None,
                    16,
                    None,
                    ValueDomain::Map {
                        key_subtype: PropertySubType::None,
                        value: Box::new(morph_weight),
                    },
                ),
                false,
                None,
            ),
            field(
                "showNodes",
                prop_with_meta(
                    "showNodes",
                    "Show Mesh Nodes",
                    None,
                    18,
                    None,
                    ValueDomain::List {
                        item: Box::new(PropertySchema::new("nodeName", ValueDomain::String)),
                        min_len: None,
                        max_len: None,
                    },
                ),
                false,
                None,
            ),
            field(
                "hideNodes",
                prop_with_meta(
                    "hideNodes",
                    "Hide Mesh Nodes",
                    None,
                    20,
                    None,
                    ValueDomain::List {
                        item: Box::new(PropertySchema::new("nodeName", ValueDomain::String)),
                        min_len: None,
                        max_len: None,
                    },
                ),
                false,
                None,
            ),
        ],
    );

    let pose_entry_union = || ValueDomain::Union {
        members: vec![
            UnionMemberSchema {
                member_id: "shorthand".into(),
                label: "Clip / Motion".into(),
                schema: PropertySchema::new("target", ValueDomain::String),
            },
            UnionMemberSchema {
                member_id: "definition".into(),
                label: "Pose Definition".into(),
                schema: PropertySchema::new(
                    "definition",
                    ValueDomain::Struct(StructSchemaRef::from("CharacterPoseDefinition")),
                ),
            },
        ],
    };

    // 7. CharacterVideoConfig
    let mut video_scale = prop_with_meta("scale", "Scale", None, 10, None, ValueDomain::Float);
    video_scale.subtype = PropertySubType::Multiplier;
    video_scale.numeric = Some(min_bounded_float_policy(
        0.01,
        100.0,
        0.1,
        4.0,
        0.01,
        2,
        PropertyUnit::Multiplier,
        0.0001,
    ));
    let mut video_offset = prop_with_meta(
        "offset",
        "Offset",
        None,
        12,
        None,
        ValueDomain::VecN {
            dim: 2,
            scalar: ScalarKind::Float,
        },
    );
    video_offset.subtype = PropertySubType::Vec2Position;
    let mut video_size_inner = PropertySchema::new(
        "videoSizeVec",
        ValueDomain::VecN {
            dim: 2,
            scalar: ScalarKind::Float,
        },
    );
    video_size_inner.subtype = PropertySubType::Vec2Size;
    insert_struct(
        bundle,
        "CharacterVideoConfig",
        "character",
        "Video actor scaling, offset, and pose mapping section.",
        RecordSemantics::Complete,
        EmptyContainerPolicy::Preserve,
        vec![
            field("scale", video_scale, false, Some(PropertyLiteral::float(1.0))),
            field(
                "offset",
                video_offset,
                false,
                Some(PropertyLiteral::Vector(vec![
                    NumericLiteral::Float(0.0),
                    NumericLiteral::Float(0.0),
                ])),
            ),
            field(
                "size",
                prop_with_meta("size", "Display Size", None, 14, None, ValueDomain::Optional(Box::new(video_size_inner))),
                false,
                None,
            ),
            field(
                "poses",
                prop_with_meta(
                    "poses",
                    "Poses",
                    None,
                    16,
                    None,
                    ValueDomain::Map {
                        key_subtype: PropertySubType::None,
                        value: Box::new(PropertySchema::new("poseEntry", pose_entry_union())),
                    },
                ),
                false,
                None,
            ),
        ],
    );

    // 8. CharacterGltfCamera
    let mut cam_dist = prop_with_meta("distance", "Camera Distance", None, 10, None, ValueDomain::Float);
    cam_dist.numeric = Some(min_bounded_float_policy(
        0.05,
        100.0,
        0.5,
        10.0,
        0.05,
        2,
        PropertyUnit::Meters,
        0.0001,
    ));
    let mut cam_fov = prop_with_meta("fovDeg", "Vertical FOV", None, 12, None, ValueDomain::Float);
    cam_fov.subtype = PropertySubType::AngleDeg;
    cam_fov.numeric = Some(bounded_float_policy(
        1.0,
        175.0,
        15.0,
        90.0,
        0.5,
        1,
        PropertyUnit::Degrees,
        1.0,
        179.0,
    ));
    let mut cam_look_at = prop_with_meta(
        "lookAt",
        "Look-At Target",
        None,
        14,
        None,
        ValueDomain::VecN {
            dim: 3,
            scalar: ScalarKind::Float,
        },
    );
    cam_look_at.subtype = PropertySubType::Vec3Position;
    let mut cam_offset = prop_with_meta(
        "offset",
        " Framing Offset",
        None,
        16,
        None,
        ValueDomain::VecN {
            dim: 2,
            scalar: ScalarKind::Float,
        },
    );
    cam_offset.meta.label = "Framing Offset".into();
    cam_offset.subtype = PropertySubType::Vec2Position;
    let mut cam_res = prop_with_meta(
        "resolution",
        "Render Resolution",
        None,
        18,
        None,
        ValueDomain::VecN {
            dim: 2,
            scalar: ScalarKind::UInt,
        },
    );
    cam_res.subtype = PropertySubType::Vec2Size;
    cam_res.numeric = Some(bounded_int_policy(
        16.0,
        8_192.0,
        256.0,
        4_096.0,
        16.0,
        PropertyUnit::Pixels,
        1.0,
        16_384.0,
    ));
    let mut cam_light = prop_with_meta("lightIntensity", "Light Intensity", None, 20, None, ValueDomain::Float);
    cam_light.numeric = Some(min_bounded_float_policy(
        0.0,
        100.0,
        0.0,
        5.0,
        0.05,
        2,
        PropertyUnit::Multiplier,
        0.0,
    ));
    insert_struct(
        bundle,
        "CharacterGltfCamera",
        "character",
        "Offscreen portrait camera framing and lighting for a 3D glTF character.",
        RecordSemantics::Complete,
        EmptyContainerPolicy::Preserve,
        vec![
            field("distance", cam_dist, false, Some(PropertyLiteral::float(2.2))),
            field("fovDeg", cam_fov, false, Some(PropertyLiteral::float(35.0))),
            field(
                "lookAt",
                cam_look_at,
                false,
                Some(PropertyLiteral::Vector(vec![
                    NumericLiteral::Float(0.0),
                    NumericLiteral::Float(1.0),
                    NumericLiteral::Float(0.0),
                ])),
            ),
            field(
                "offset",
                cam_offset,
                false,
                Some(PropertyLiteral::Vector(vec![
                    NumericLiteral::Float(0.0),
                    NumericLiteral::Float(0.0),
                ])),
            ),
            field(
                "resolution",
                cam_res,
                false,
                Some(PropertyLiteral::Vector(vec![
                    NumericLiteral::UInt(1024),
                    NumericLiteral::UInt(1024),
                ])),
            ),
            field("lightIntensity", cam_light, false, Some(PropertyLiteral::float(1.0))),
        ],
    );

    // 9. ToonMaterialOverride & ToonConfig (matching `crate::toon::config` real validate() bounds)
    let opt_toon_float = |id: &str, label: &str, order: i32, policy: NumericPolicy| {
        let mut inner = PropertySchema::new(format!("{id}Val"), ValueDomain::Float);
        inner.numeric = Some(policy);
        let prop = prop_with_meta(
            id,
            label,
            None,
            order,
            None,
            ValueDomain::Optional(Box::new(inner)),
        );
        field(id, prop, false, None)
    };
    let opt_toon_color = |id: &str, label: &str, order: i32| {
        let inner = srgb_float01_color_prop(&format!("{id}Val"), label, None, order, false);
        let prop = prop_with_meta(
            id,
            label,
            None,
            order,
            None,
            ValueDomain::Optional(Box::new(inner)),
        );
        field(id, prop, false, None)
    };
    insert_struct(
        bundle,
        "ToonMaterialOverride",
        "character",
        "Per-material cel/toon shading overrides keyed by material or node name.",
        RecordSemantics::SparseMerge,
        EmptyContainerPolicy::PruneIfEquivalentToAbsent,
        vec![
            opt_toon_color("shadeColor", "Shade Color", 10),
            opt_toon_float(
                "threshold",
                "Terminator Threshold",
                12,
                bounded_float_policy(-1.0, 1.0, -0.5, 0.5, 0.01, 2, PropertyUnit::None, -1.0, 1.0),
            ),
            opt_toon_float(
                "softness",
                "Band Softness",
                14,
                bounded_float_policy(0.001, 1.0, 0.001, 0.25, 0.005, 3, PropertyUnit::None, 0.001, 1.0),
            ),
            opt_toon_float(
                "shadingWeight",
                "Shading Weight",
                16,
                bounded_float_policy(0.0, 1.0, 0.0, 1.0, 0.01, 2, PropertyUnit::None, 0.0, 1.0),
            ),
            opt_toon_float(
                "specularStrength",
                "Specular Strength",
                18,
                min_bounded_float_policy(0.0, 16.0, 0.0, 1.0, 0.01, 2, PropertyUnit::None, 0.0),
            ),
            opt_toon_float(
                "specularThreshold",
                "Specular Threshold",
                20,
                bounded_float_policy(0.0, 0.999, 0.5, 0.99, 0.01, 3, PropertyUnit::None, 0.0, 0.999),
            ),
            opt_toon_float(
                "rimStrength",
                "Rim Strength",
                22,
                min_bounded_float_policy(0.0, 16.0, 0.0, 1.0, 0.01, 2, PropertyUnit::None, 0.0),
            ),
            opt_toon_float(
                "rimWidth",
                "Rim Width",
                24,
                bounded_float_policy(0.001, 1.0, 0.05, 0.8, 0.01, 2, PropertyUnit::None, 0.001, 1.0),
            ),
            opt_toon_color("rimColor", "Rim Color", 26),
            opt_toon_float(
                "outlineWidth",
                "Outline Width (px)",
                28,
                min_bounded_float_policy(0.0, 32.0, 0.0, 4.0, 0.05, 2, PropertyUnit::Pixels, 0.0),
            ),
            opt_toon_color("outlineColor", "Outline Color", 30),
            field(
                "isFace",
                prop_with_meta(
                    "isFace",
                    "Is Face Material",
                    None,
                    32,
                    None,
                    ValueDomain::Optional(Box::new(PropertySchema::new("isFaceVal", ValueDomain::Bool))),
                ),
                false,
                None,
            ),
            opt_toon_float(
                "faceNormalBlend",
                "Face Normal Blend",
                34,
                bounded_float_policy(0.0, 1.0, 0.0, 1.0, 0.01, 2, PropertyUnit::None, 0.0, 1.0),
            ),
        ],
    );

    let toon_float = |id: &str, label: &str, order: i32, policy: NumericPolicy, default_v: f64| {
        let mut prop = prop_with_meta(id, label, Some("Toon"), order, None, ValueDomain::Float);
        prop.numeric = Some(policy);
        field(id, prop, false, Some(PropertyLiteral::float(default_v)))
    };
    insert_struct(
        bundle,
        "ToonConfig",
        "character",
        "Cel/toon shading configuration for 3D glTF characters.",
        RecordSemantics::Complete,
        EmptyContainerPolicy::Preserve,
        vec![
            field(
                "shadeColor",
                srgb_float01_color_prop("shadeColor", "Shade Color", Some("Toon"), 10, false),
                false,
                Some(PropertyLiteral::Vector(vec![
                    NumericLiteral::Float(0.78),
                    NumericLiteral::Float(0.70),
                    NumericLiteral::Float(0.76),
                ])),
            ),
            toon_float(
                "threshold",
                "Terminator Threshold",
                12,
                bounded_float_policy(-1.0, 1.0, -0.5, 0.5, 0.01, 2, PropertyUnit::None, -1.0, 1.0),
                0.0,
            ),
            toon_float(
                "softness",
                "Band Softness",
                14,
                bounded_float_policy(0.001, 1.0, 0.001, 0.25, 0.005, 3, PropertyUnit::None, 0.001, 1.0),
                0.04,
            ),
            toon_float(
                "shadingWeight",
                "Shading Weight",
                16,
                bounded_float_policy(0.0, 1.0, 0.0, 1.0, 0.01, 2, PropertyUnit::None, 0.0, 1.0),
                1.0,
            ),
            toon_float(
                "specularStrength",
                "Specular Strength",
                18,
                min_bounded_float_policy(0.0, 16.0, 0.0, 1.0, 0.01, 2, PropertyUnit::None, 0.0),
                0.15,
            ),
            toon_float(
                "specularThreshold",
                "Specular Threshold",
                20,
                bounded_float_policy(0.0, 0.999, 0.5, 0.99, 0.01, 3, PropertyUnit::None, 0.0, 0.999),
                0.90,
            ),
            toon_float(
                "rimStrength",
                "Rim Strength",
                22,
                min_bounded_float_policy(0.0, 16.0, 0.0, 1.0, 0.01, 2, PropertyUnit::None, 0.0),
                0.22,
            ),
            toon_float(
                "rimWidth",
                "Rim Width",
                24,
                bounded_float_policy(0.001, 1.0, 0.05, 0.8, 0.01, 2, PropertyUnit::None, 0.001, 1.0),
                0.38,
            ),
            field(
                "rimColor",
                srgb_float01_color_prop("rimColor", "Rim Color", Some("Toon"), 26, false),
                false,
                Some(PropertyLiteral::Vector(vec![
                    NumericLiteral::Float(1.0),
                    NumericLiteral::Float(0.98),
                    NumericLiteral::Float(0.96),
                ])),
            ),
            toon_float(
                "outlineWidth",
                "Outline Width (px)",
                28,
                min_bounded_float_policy(0.0, 32.0, 0.0, 4.0, 0.05, 2, PropertyUnit::Pixels, 0.0),
                1.25,
            ),
            field(
                "outlineColor",
                srgb_float01_color_prop("outlineColor", "Outline Color", Some("Toon"), 30, false),
                false,
                Some(PropertyLiteral::Vector(vec![
                    NumericLiteral::Float(0.34),
                    NumericLiteral::Float(0.26),
                    NumericLiteral::Float(0.30),
                ])),
            ),
            field(
                "faceAnchor",
                prop_with_meta(
                    "faceAnchor",
                    "Face Anchor Bone",
                    Some("Face Normals"),
                    32,
                    None,
                    ValueDomain::Optional(Box::new(PropertySchema::new("boneName", ValueDomain::String))),
                ),
                false,
                None,
            ),
            field(
                "faceForward",
                prop_with_meta(
                    "faceForward",
                    "Face Forward Axis",
                    Some("Face Normals"),
                    34,
                    None,
                    ValueDomain::VecN {
                        dim: 3,
                        scalar: ScalarKind::Float,
                    },
                ),
                false,
                Some(PropertyLiteral::Vector(vec![
                    NumericLiteral::Float(0.0),
                    NumericLiteral::Float(0.0),
                    NumericLiteral::Float(1.0),
                ])),
            ),
            field(
                "faceUp",
                prop_with_meta(
                    "faceUp",
                    "Face Up Axis",
                    Some("Face Normals"),
                    36,
                    None,
                    ValueDomain::VecN {
                        dim: 3,
                        scalar: ScalarKind::Float,
                    },
                ),
                false,
                Some(PropertyLiteral::Vector(vec![
                    NumericLiteral::Float(0.0),
                    NumericLiteral::Float(1.0),
                    NumericLiteral::Float(0.0),
                ])),
            ),
            field(
                "faceCenter",
                prop_with_meta(
                    "faceCenter",
                    "Face Center Offset",
                    Some("Face Normals"),
                    38,
                    None,
                    ValueDomain::Optional(Box::new(PropertySchema::new(
                        "faceCenterVec",
                        ValueDomain::VecN {
                            dim: 3,
                            scalar: ScalarKind::Float,
                        },
                    ))),
                ),
                false,
                None,
            ),
            toon_float(
                "faceNormalBlend",
                "Face Normal Blend",
                40,
                bounded_float_policy(0.0, 1.0, 0.0, 1.0, 0.01, 2, PropertyUnit::None, 0.0, 1.0),
                0.85,
            ),
            field(
                "materials",
                prop_with_meta(
                    "materials",
                    "Material Overrides",
                    Some("Toon"),
                    42,
                    None,
                    ValueDomain::Map {
                        key_subtype: PropertySubType::None,
                        value: Box::new(PropertySchema::new(
                            "materialOverride",
                            ValueDomain::Struct(StructSchemaRef::from("ToonMaterialOverride")),
                        )),
                    },
                ),
                false,
                None,
            ),
        ],
    );

    let shading_union = || ValueDomain::Union {
        members: vec![
            UnionMemberSchema {
                member_id: "preset".into(),
                label: "Preset".into(),
                schema: PropertySchema::new(
                    "preset",
                    ValueDomain::Enum(EnumSchemaRef::from("GltfShadingPreset")),
                ),
            },
            UnionMemberSchema {
                member_id: "toon".into(),
                label: "Custom Toon Config".into(),
                schema: PropertySchema::new(
                    "toon",
                    ValueDomain::Struct(StructSchemaRef::from("ToonConfig")),
                ),
            },
        ],
    };

    // 10. CharacterGltfConfig
    let mut gltf_model = prop_with_meta("model", "3D Model", None, 10, None, ValueDomain::String);
    gltf_model.subtype = PropertySubType::AssetPath(AssetKind::Model3d);
    let mut gltf_scale = prop_with_meta("scale", "Scale", None, 16, None, ValueDomain::Float);
    gltf_scale.subtype = PropertySubType::Multiplier;
    gltf_scale.numeric = Some(min_bounded_float_policy(
        0.001,
        100.0,
        0.1,
        4.0,
        0.01,
        2,
        PropertyUnit::Multiplier,
        0.0001,
    ));
    let mut gltf_offset = prop_with_meta(
        "offset",
        "Offset",
        None,
        18,
        None,
        ValueDomain::VecN {
            dim: 2,
            scalar: ScalarKind::Float,
        },
    );
    gltf_offset.subtype = PropertySubType::Vec2Position;
    insert_struct(
        bundle,
        "CharacterGltfConfig",
        "character",
        "3D glTF model, portrait camera, poses, and shading configuration.",
        RecordSemantics::Complete,
        EmptyContainerPolicy::Preserve,
        vec![
            field("model", gltf_model, false, None),
            field(
                "camera",
                prop_with_meta(
                    "camera",
                    "Camera",
                    None,
                    12,
                    None,
                    ValueDomain::Struct(StructSchemaRef::from("CharacterGltfCamera")),
                ),
                false,
                None,
            ),
            field(
                "poses",
                prop_with_meta(
                    "poses",
                    "Poses",
                    None,
                    14,
                    None,
                    ValueDomain::Map {
                        key_subtype: PropertySubType::None,
                        value: Box::new(PropertySchema::new("poseEntry", pose_entry_union())),
                    },
                ),
                false,
                None,
            ),
            field("scale", gltf_scale, false, Some(PropertyLiteral::float(1.0))),
            field(
                "offset",
                gltf_offset,
                false,
                Some(PropertyLiteral::Vector(vec![
                    NumericLiteral::Float(0.0),
                    NumericLiteral::Float(0.0),
                ])),
            ),
            field(
                "shading",
                prop_with_meta("shading", "Shading", None, 20, None, shading_union()),
                false,
                Some(PropertyLiteral::unit_enum("pbr")),
            ),
        ],
    );

    // 11. Root CharacterDefinition (`*.char.hson`)
    let char_name = prop_with_meta(
        "name",
        "Character ID",
        Some("Identity"),
        10,
        Some("Canonical character identifier referenced by `char(\"id\")` in story scripts."),
        ValueDomain::String,
    );
    let char_kind = prop_with_meta(
        "kind",
        "Actor Mode",
        Some("Identity"),
        12,
        Some("Character presentation mode (`.layered2d`, `.video`, or `.gltf`)."),
        ValueDomain::Enum(EnumSchemaRef::from("CharacterKind")),
    );

    let is_layered2d = ConditionExpr::VariantIs("../kind".into(), "layered2d".into());
    let is_video = ConditionExpr::VariantIs("../kind".into(), "video".into());
    let is_gltf = ConditionExpr::VariantIs("../kind".into(), "gltf".into());

    let mut slots_prop = prop_with_meta(
        "slots",
        "Slots",
        Some("Layered 2D"),
        20,
        Some("Ordered mutually exclusive sprite part slots (e.g. `[\"body\", \"eyes\", \"mouth\"]`)."),
        ValueDomain::List {
            item: Box::new(PropertySchema::new("slot", ValueDomain::String)),
            min_len: None,
            max_len: None,
        },
    );
    slots_prop.meta.visible_when = Some(is_layered2d.clone());

    let mut parts_prop = prop_with_meta(
        "parts",
        "Parts",
        Some("Layered 2D"),
        22,
        Some("Named sprite parts composed into expressions."),
        ValueDomain::Map {
            key_subtype: PropertySubType::None,
            value: Box::new(PropertySchema::new(
                "part",
                ValueDomain::Struct(StructSchemaRef::from("CharacterPartDefinition")),
            )),
        },
    );
    parts_prop.meta.visible_when = Some(is_layered2d.clone());

    let expr_entry_union = ValueDomain::Union {
        members: vec![
            UnionMemberSchema {
                member_id: "partList".into(),
                label: "Part List".into(),
                schema: PropertySchema::new(
                    "parts",
                    ValueDomain::List {
                        item: Box::new(PropertySchema::new("partId", ValueDomain::String)),
                        min_len: None,
                        max_len: None,
                    },
                ),
            },
            UnionMemberSchema {
                member_id: "definition".into(),
                label: "Expression Definition".into(),
                schema: PropertySchema::new(
                    "definition",
                    ValueDomain::Struct(StructSchemaRef::from("CharacterExpressionDefinition")),
                ),
            },
        ],
    };
    let mut expressions_prop = prop_with_meta(
        "expressions",
        "Expressions",
        Some("Layered 2D"),
        24,
        Some("Named expression and pose presets for layered 2D characters."),
        ValueDomain::Map {
            key_subtype: PropertySubType::None,
            value: Box::new(PropertySchema::new("expression", expr_entry_union)),
        },
    );
    expressions_prop.meta.visible_when = Some(is_layered2d.clone());

    let mut basis_prop = prop_with_meta(
        "basis",
        "Basis Stack",
        Some("Layered 2D"),
        26,
        Some("Always-applied base parts and expressions evaluated before per-call `.pose(...)` overrides."),
        ValueDomain::List {
            item: Box::new(PropertySchema::new("basisItem", ValueDomain::String)),
            min_len: None,
            max_len: None,
        },
    );
    basis_prop.meta.visible_when = Some(is_layered2d);

    let default_expr = prop_with_meta(
        "defaultExpression",
        "Default Expression",
        Some("Defaults"),
        30,
        None,
        ValueDomain::Optional(Box::new(PropertySchema::new("exprName", ValueDomain::String))),
    );
    let default_motion = prop_with_meta(
        "defaultMotion",
        "Default Motion",
        Some("Defaults"),
        32,
        None,
        ValueDomain::Optional(Box::new(PropertySchema::new("motionName", ValueDomain::String))),
    );
    let mut default_fade = prop_with_meta(
        "defaultFadeMs",
        "Default Fade (ms)",
        Some("Defaults"),
        34,
        Some("Default cross-fade duration in milliseconds (defaults to 180 ms)."),
        ValueDomain::Float,
    );
    default_fade.numeric = Some(bounded_float_policy(
        0.0,
        60_000.0,
        0.0,
        2_000.0,
        10.0,
        0,
        PropertyUnit::Milliseconds,
        0.0,
        3_600_000.0,
    ));

    let motion_entry_union = ValueDomain::Union {
        members: vec![
            UnionMemberSchema {
                member_id: "clip".into(),
                label: "Clip / Preset".into(),
                schema: PropertySchema::new("clip", ValueDomain::String),
            },
            UnionMemberSchema {
                member_id: "definition".into(),
                label: "Motion Definition".into(),
                schema: PropertySchema::new(
                    "definition",
                    ValueDomain::Struct(StructSchemaRef::from("CharacterMotionDefinition")),
                ),
            },
        ],
    };
    let motions_prop = prop_with_meta(
        "motions",
        "Motions",
        Some("Motions"),
        40,
        Some("Named looping or one-shot motion clips."),
        ValueDomain::Map {
            key_subtype: PropertySubType::None,
            value: Box::new(PropertySchema::new("motion", motion_entry_union)),
        },
    );
    let transitions_prop = prop_with_meta(
        "transitions",
        "Transition Rules",
        Some("Motions"),
        42,
        Some("Automatic bridge clips played when transitioning between motions."),
        ValueDomain::List {
            item: Box::new(PropertySchema::new(
                "rule",
                ValueDomain::Struct(StructSchemaRef::from("CharacterTransitionRule")),
            )),
            min_len: None,
            max_len: None,
        },
    );

    let mut top_model_inner = PropertySchema::new("modelPath", ValueDomain::String);
    top_model_inner.subtype = PropertySubType::AssetPath(AssetKind::Model3d);
    let mut top_model = prop_with_meta(
        "model",
        "3D Model",
        Some("3D glTF"),
        50,
        Some("Virtual path to the `.glb` or `.gltf` character asset."),
        ValueDomain::Optional(Box::new(top_model_inner)),
    );
    top_model.meta.visible_when = Some(is_gltf.clone());

    let mut top_camera = prop_with_meta(
        "camera",
        "3D Camera",
        Some("3D glTF"),
        52,
        None,
        ValueDomain::Optional(Box::new(PropertySchema::new(
            "cameraVal",
            ValueDomain::Struct(StructSchemaRef::from("CharacterGltfCamera")),
        ))),
    );
    top_camera.meta.visible_when = Some(is_gltf.clone());

    let mut top_shading = prop_with_meta(
        "shading",
        "3D Shading",
        Some("3D glTF"),
        54,
        None,
        ValueDomain::Optional(Box::new(PropertySchema::new("shadingVal", shading_union()))),
    );
    top_shading.meta.visible_when = Some(is_gltf.clone());

    let poses_prop = prop_with_meta(
        "poses",
        "Poses",
        Some("Poses"),
        60,
        Some("Named video or 3D glTF pose presets."),
        ValueDomain::Map {
            key_subtype: PropertySubType::None,
            value: Box::new(PropertySchema::new("pose", pose_entry_union())),
        },
    );

    let mut root_scale = prop_with_meta(
        "scale",
        "Base Scale",
        Some("Transform"),
        70,
        None,
        ValueDomain::Float,
    );
    root_scale.subtype = PropertySubType::Multiplier;
    root_scale.numeric = Some(min_bounded_float_policy(
        0.001,
        100.0,
        0.1,
        4.0,
        0.01,
        2,
        PropertyUnit::Multiplier,
        0.0001,
    ));
    let mut root_offset = prop_with_meta(
        "offset",
        "Base Offset",
        Some("Transform"),
        72,
        None,
        ValueDomain::VecN {
            dim: 2,
            scalar: ScalarKind::Float,
        },
    );
    root_offset.subtype = PropertySubType::Vec2Position;
    let mut root_size_inner = PropertySchema::new(
        "sizeVec",
        ValueDomain::VecN {
            dim: 2,
            scalar: ScalarKind::Float,
        },
    );
    root_size_inner.subtype = PropertySubType::Vec2Size;
    let root_size = prop_with_meta(
        "size",
        "Display Size",
        Some("Transform"),
        74,
        None,
        ValueDomain::Optional(Box::new(root_size_inner)),
    );

    let mut video_sec = prop_with_meta(
        "video",
        "Video Section",
        Some("Video"),
        80,
        None,
        ValueDomain::Optional(Box::new(PropertySchema::new(
            "videoCfg",
            ValueDomain::Struct(StructSchemaRef::from("CharacterVideoConfig")),
        ))),
    );
    video_sec.meta.visible_when = Some(is_video);

    let mut gltf_sec = prop_with_meta(
        "gltf",
        "glTF Section",
        Some("3D glTF"),
        82,
        None,
        ValueDomain::Optional(Box::new(PropertySchema::new(
            "gltfCfg",
            ValueDomain::Struct(StructSchemaRef::from("CharacterGltfConfig")),
        ))),
    );
    gltf_sec.meta.visible_when = Some(is_gltf);

    insert_struct(
        bundle,
        "CharacterDefinition",
        "character",
        "Root character descriptor document (`*.char.hson`) supporting Layered 2D, Video, and 3D glTF actors.",
        RecordSemantics::Complete,
        EmptyContainerPolicy::Preserve,
        vec![
            field("name", char_name, false, None),
            field(
                "kind",
                char_kind,
                false,
                Some(PropertyLiteral::unit_enum("layered2d")),
            ),
            field("slots", slots_prop, false, None),
            field("parts", parts_prop, false, None),
            field("expressions", expressions_prop, false, None),
            field("basis", basis_prop, false, None),
            field("defaultExpression", default_expr, false, None),
            field("defaultMotion", default_motion, false, None),
            field("defaultFadeMs", default_fade, false, Some(PropertyLiteral::float(180.0))),
            field("motions", motions_prop, false, None),
            field("transitions", transitions_prop, false, None),
            field("model", top_model, false, None),
            field("camera", top_camera, false, None),
            field("shading", top_shading, false, None),
            field("poses", poses_prop, false, None),
            field("scale", root_scale, false, Some(PropertyLiteral::float(1.0))),
            field(
                "offset",
                root_offset,
                false,
                Some(PropertyLiteral::Vector(vec![
                    NumericLiteral::Float(0.0),
                    NumericLiteral::Float(0.0),
                ])),
            ),
            field("size", root_size, false, None),
            field("video", video_sec, false, None),
            field("gltf", gltf_sec, false, None),
        ],
    );
}
