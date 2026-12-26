use std::collections::BTreeSet;

use hiraku_schema::{
    EmptyContainerPolicy, EnumSchemaRef, NumericContract, NumericLiteral, NumericPolicy,
    NumericRange, PluginSchemaBundle, PreviewCapability, PropertyLiteral, PropertySchema,
    PropertySubType, PropertyUnit, QuickPickSpec, RecordSemantics, ScriptDomain,
    StructFieldSchema, StructSchema, StructSchemaRef, UiMeta, ValueDomain,
};

use super::state::SettingsTab;
use super::*;
use crate::ui::universal_inspector::StructInspectorSpec;

pub(super) const SETTINGS_DOC_PATH: &str = "settings.hson";
pub(super) const CUSTOM_DRAWER_GAMEPAD_NAV: &str = "hiraku.settings.gamepad_navigation";
pub(super) const CUSTOM_DRAWER_LOCALIZATION: &str = "hiraku.settings.localization";
pub(super) const USER_PREFERENCES_STRUCT_ID: &str = "UserPreferencesSettings";
pub(super) const READING_PREFERENCES_STRUCT_ID: &str = "ReadingPreferencesSettings";

/// Localized display label for a `BlendSpace` choice chip.
pub(super) fn blend_space_label(mode: hiraku_engine::BlendSpace) -> String {
    match mode {
        hiraku_engine::BlendSpace::Linear => tr("project_settings.blend_space_linear"),
        hiraku_engine::BlendSpace::Srgb => tr("project_settings.blend_space_srgb"),
    }
}

/// Authoritative root [`StructSchemaRef`] for `"settings.hson"` from `hiraku_engine::authoring`.
pub(super) fn settings_root_schema_ref() -> StructSchemaRef {
    hiraku_engine::authoring::hson_document_root_schema(SETTINGS_DOC_PATH)
        .unwrap_or_else(|| StructSchemaRef::from("ProjectSettings"))
}

/// Root [`PropertyAddress`] targeting `"settings.hson"` via `TargetId::HsonRoot`.
pub(super) fn settings_root_address() -> PropertyAddress {
    PropertyAddress::new(
        DocumentId::new(SETTINGS_DOC_PATH),
        TargetId::hson_root(settings_root_schema_ref()),
        PropertyPath::root(),
    )
}

fn pref_prop(
    id: &str,
    label: &str,
    section: &str,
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
            section: Some(section.to_owned()),
            tooltip: tooltip.map(str::to_owned),
            order,
            preview: PreviewCapability::DebouncedReload,
            ..UiMeta::default()
        },
    }
}

fn bounded_pref_float(
    id: &str,
    label: &str,
    section: &str,
    order: i32,
    min: f64,
    max: f64,
    step: f64,
    subtype: PropertySubType,
    suggested: f64,
) -> PropertySchema {
    let mut p = pref_prop(id, label, section, order, None, ValueDomain::Float);
    p.subtype = subtype;
    p.numeric = Some(NumericPolicy::with_contract(
        NumericRange {
            soft_min: Some(min),
            soft_max: Some(max),
            hard_min: Some(min),
            hard_max: Some(max),
            step,
            precision: Some(3),
            unit: PropertyUnit::None,
        },
        NumericContract::bounded(min, max),
    ));
    p.meta.suggested_value = Some(PropertyLiteral::float(suggested));
    p
}

fn quick_pick(label: impl Into<String>, value: PropertyLiteral) -> QuickPickSpec {
    QuickPickSpec {
        label: label.into(),
        value,
        badge: None,
    }
}

fn struct_field(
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

/// Builds the complete Project Settings [`PluginSchemaBundle`] anchored on
/// `hiraku_engine::authoring::data_schema_bundle()`, enriching UI quick-picks, Tier-1 custom
/// drawers for `gamepadNavigation` / `localization`, and structured `userPreferences` schemas.
pub(super) fn build_project_settings_schema_bundle() -> PluginSchemaBundle {
    let mut bundle = hiraku_engine::authoring::data_schema_bundle();

    // 1. Localize `BlendSpace` variant labels while preserving canonical `"linear"` / `"srgb"` IDs.
    if let Some(blend_enum) = bundle.enums.get_mut(&EnumSchemaRef::from("BlendSpace")) {
        for variant in &mut blend_enum.variants {
            if variant.name == "linear" {
                variant.label = blend_space_label(hiraku_engine::BlendSpace::Linear);
            } else if variant.name == "srgb" {
                variant.label = blend_space_label(hiraku_engine::BlendSpace::Srgb);
            }
        }
    }

    // 2. Ensure `GamepadNavigationSettings` includes all 6 `HirakuGamepadNavigation` fields.
    if let Some(gp_struct) = bundle
        .structs
        .get_mut(&StructSchemaRef::from("GamepadNavigationSettings"))
    {
        if gp_struct.field("rightTriggerSkips").is_none() {
            let prop = pref_prop(
                "rightTriggerSkips",
                "Right Trigger Skips",
                "Input",
                13,
                Some("Allow the right trigger to activate dialogue skip mode."),
                ValueDomain::Bool,
            );
            gp_struct.fields.push(struct_field(
                "rightTriggerSkips",
                prop,
                false,
                Some(PropertyLiteral::bool(false)),
            ));
        }
        if gp_struct.field("cardinalNavigation").is_none() {
            let prop = pref_prop(
                "cardinalNavigation",
                "Cardinal Navigation",
                "Input",
                13,
                Some("Enable 2D cardinal directional UI focus movement."),
                ValueDomain::Bool,
            );
            gp_struct.fields.push(struct_field(
                "cardinalNavigation",
                prop,
                false,
                Some(PropertyLiteral::bool(false)),
            ));
        }
        gp_struct
            .fields
            .sort_by_key(|f| (f.property.meta.order, f.name.clone()));
    }

    // 3. Register `ReadingPreferencesSettings` & `UserPreferencesSettings` (`SparseMerge` +
    //    `PruneIfEquivalentToAbsent`) so `userPreferences` edits patch float/bool/map entries
    //    losslessly while leaving any unknown custom preference keys untouched.
    let mut auto_voice_prop = pref_prop(
        "autoVoice",
        "Auto Voice Mode",
        "Reading",
        20,
        Some("Voice playback policy during auto-advance (`always`, `nextVoiced`, or `never`)."),
        ValueDomain::String,
    );
    auto_voice_prop.meta.quick_picks = vec![
        quick_pick("always", PropertyLiteral::string("always")),
        quick_pick("nextVoiced", PropertyLiteral::string("nextVoiced")),
        quick_pick("never", PropertyLiteral::string("never")),
    ];

    let reading_id = StructSchemaRef::from(READING_PREFERENCES_STRUCT_ID);
    bundle.structs.insert(
        reading_id.clone(),
        StructSchema {
            id: reading_id.clone(),
            public_name: READING_PREFERENCES_STRUCT_ID.into(),
            domain: ScriptDomain::Data,
            module: Some("settings".into()),
            doc: Some("Default reading & skip preferences under `userPreferences.reading`.".into()),
            semantics: RecordSemantics::SparseMerge,
            empty_container_policy: EmptyContainerPolicy::PruneIfEquivalentToAbsent,
            fields: vec![
                struct_field(
                    "skipTimeScale",
                    bounded_pref_float(
                        "skipTimeScale",
                        "Skip Time Scale",
                        "Reading",
                        10,
                        0.0,
                        1.0,
                        0.01,
                        PropertySubType::Factor,
                        0.1,
                    ),
                    false,
                    None,
                ),
                struct_field(
                    "highlightRead",
                    pref_prop(
                        "highlightRead",
                        "Highlight Read Text",
                        "Reading",
                        12,
                        None,
                        ValueDomain::Bool,
                    ),
                    false,
                    Some(PropertyLiteral::bool(false)),
                ),
                struct_field(
                    "skipUnread",
                    pref_prop(
                        "skipUnread",
                        "Skip Unread Text",
                        "Reading",
                        14,
                        None,
                        ValueDomain::Bool,
                    ),
                    false,
                    Some(PropertyLiteral::bool(false)),
                ),
                struct_field(
                    "skipAfterChoice",
                    pref_prop(
                        "skipAfterChoice",
                        "Continue Skip After Choice",
                        "Reading",
                        16,
                        None,
                        ValueDomain::Bool,
                    ),
                    false,
                    Some(PropertyLiteral::bool(false)),
                ),
                struct_field(
                    "autoAfterChoice",
                    pref_prop(
                        "autoAfterChoice",
                        "Continue Auto After Choice",
                        "Reading",
                        18,
                        None,
                        ValueDomain::Bool,
                    ),
                    false,
                    Some(PropertyLiteral::bool(true)),
                ),
                struct_field("autoVoice", auto_voice_prop, false, None),
            ],
        },
    );

    let mut reading_container_prop = pref_prop(
        "reading",
        "Reading Defaults",
        "Text Pacing & Reading",
        30,
        None,
        ValueDomain::Struct(reading_id),
    );
    reading_container_prop.empty_container_policy =
        EmptyContainerPolicy::PruneIfEquivalentToAbsent;

    let mut char_vol_val = bounded_pref_float(
        "volume",
        "Volume",
        "Character Voice Volumes",
        10,
        0.0,
        1.0,
        0.01,
        PropertySubType::Factor,
        1.0,
    );
    char_vol_val.meta.suggested_value = Some(PropertyLiteral::float(1.0));
    let mut char_voice_vols_prop = pref_prop(
        "characterVoiceVolumes",
        "Per-Character Voice Volumes",
        "Character Voice Volumes",
        10,
        Some("Per-character voice volume overrides (`0.0..=1.0`)."),
        ValueDomain::Map {
            key_subtype: PropertySubType::None,
            value: Box::new(char_vol_val),
        },
    );
    char_voice_vols_prop.empty_container_policy = EmptyContainerPolicy::PruneIfEquivalentToAbsent;

    let user_prefs_id = StructSchemaRef::from(USER_PREFERENCES_STRUCT_ID);
    bundle.structs.insert(
        user_prefs_id.clone(),
        StructSchema {
            id: user_prefs_id.clone(),
            public_name: USER_PREFERENCES_STRUCT_ID.into(),
            domain: ScriptDomain::Data,
            module: Some("settings".into()),
            doc: Some("Default player preferences under `userPreferences` in `settings.hson`.".into()),
            semantics: RecordSemantics::SparseMerge,
            empty_container_policy: EmptyContainerPolicy::PruneIfEquivalentToAbsent,
            fields: vec![
                struct_field(
                    "masterVolume",
                    bounded_pref_float(
                        "masterVolume",
                        "Master Volume",
                        "Audio Volumes",
                        10,
                        0.0,
                        1.0,
                        0.01,
                        PropertySubType::Factor,
                        1.0,
                    ),
                    false,
                    Some(PropertyLiteral::float(1.0)),
                ),
                struct_field(
                    "bgmVolume",
                    bounded_pref_float(
                        "bgmVolume",
                        "BGM Volume",
                        "Audio Volumes",
                        12,
                        0.0,
                        1.0,
                        0.01,
                        PropertySubType::Factor,
                        0.8,
                    ),
                    false,
                    Some(PropertyLiteral::float(1.0)),
                ),
                struct_field(
                    "voiceVolume",
                    bounded_pref_float(
                        "voiceVolume",
                        "Voice Volume",
                        "Audio Volumes",
                        14,
                        0.0,
                        1.0,
                        0.01,
                        PropertySubType::Factor,
                        1.0,
                    ),
                    false,
                    Some(PropertyLiteral::float(1.0)),
                ),
                struct_field(
                    "sfxVolume",
                    bounded_pref_float(
                        "sfxVolume",
                        "SFX Volume",
                        "Audio Volumes",
                        16,
                        0.0,
                        1.0,
                        0.01,
                        PropertySubType::Factor,
                        1.0,
                    ),
                    false,
                    Some(PropertyLiteral::float(1.0)),
                ),
                struct_field(
                    "movieVolume",
                    bounded_pref_float(
                        "movieVolume",
                        "Movie Volume",
                        "Audio Volumes",
                        18,
                        0.0,
                        1.0,
                        0.01,
                        PropertySubType::Factor,
                        1.0,
                    ),
                    false,
                    Some(PropertyLiteral::float(1.0)),
                ),
                struct_field(
                    "guideVolume",
                    bounded_pref_float(
                        "guideVolume",
                        "Guide Volume",
                        "Audio Volumes",
                        20,
                        0.0,
                        1.0,
                        0.01,
                        PropertySubType::Factor,
                        1.0,
                    ),
                    false,
                    Some(PropertyLiteral::float(1.0)),
                ),
                struct_field(
                    "duckBgm",
                    pref_prop(
                        "duckBgm",
                        "Duck BGM During Voice",
                        "Audio Volumes",
                        22,
                        None,
                        ValueDomain::Bool,
                    ),
                    false,
                    Some(PropertyLiteral::bool(false)),
                ),
                struct_field(
                    "duckBgmLevel",
                    bounded_pref_float(
                        "duckBgmLevel",
                        "Duck BGM Level",
                        "Audio Volumes",
                        24,
                        0.0,
                        1.0,
                        0.01,
                        PropertySubType::Factor,
                        0.45,
                    ),
                    false,
                    Some(PropertyLiteral::float(0.5)),
                ),
                struct_field(
                    "masterMuted",
                    pref_prop(
                        "masterMuted",
                        "Master Muted",
                        "Channel Mutes & Display",
                        10,
                        None,
                        ValueDomain::Bool,
                    ),
                    false,
                    Some(PropertyLiteral::bool(false)),
                ),
                struct_field(
                    "bgmMuted",
                    pref_prop(
                        "bgmMuted",
                        "BGM Muted",
                        "Channel Mutes & Display",
                        12,
                        None,
                        ValueDomain::Bool,
                    ),
                    false,
                    Some(PropertyLiteral::bool(false)),
                ),
                struct_field(
                    "voiceMuted",
                    pref_prop(
                        "voiceMuted",
                        "Voice Muted",
                        "Channel Mutes & Display",
                        14,
                        None,
                        ValueDomain::Bool,
                    ),
                    false,
                    Some(PropertyLiteral::bool(false)),
                ),
                struct_field(
                    "sfxMuted",
                    pref_prop(
                        "sfxMuted",
                        "SFX Muted",
                        "Channel Mutes & Display",
                        16,
                        None,
                        ValueDomain::Bool,
                    ),
                    false,
                    Some(PropertyLiteral::bool(false)),
                ),
                struct_field(
                    "movieMuted",
                    pref_prop(
                        "movieMuted",
                        "Movie Muted",
                        "Channel Mutes & Display",
                        18,
                        None,
                        ValueDomain::Bool,
                    ),
                    false,
                    Some(PropertyLiteral::bool(false)),
                ),
                struct_field(
                    "guideMuted",
                    pref_prop(
                        "guideMuted",
                        "Guide Muted",
                        "Channel Mutes & Display",
                        20,
                        None,
                        ValueDomain::Bool,
                    ),
                    false,
                    Some(PropertyLiteral::bool(false)),
                ),
                struct_field(
                    "screenEffects",
                    pref_prop(
                        "screenEffects",
                        "Screen Effects",
                        "Channel Mutes & Display",
                        22,
                        None,
                        ValueDomain::Bool,
                    ),
                    false,
                    Some(PropertyLiteral::bool(true)),
                ),
                struct_field(
                    "fullscreen",
                    pref_prop(
                        "fullscreen",
                        "Fullscreen",
                        "Channel Mutes & Display",
                        24,
                        None,
                        ValueDomain::Bool,
                    ),
                    false,
                    Some(PropertyLiteral::bool(false)),
                ),
                struct_field(
                    "textInterval",
                    bounded_pref_float(
                        "textInterval",
                        "Text Interval (sec/char)",
                        "Text Pacing & Reading",
                        10,
                        0.0,
                        10.0,
                        0.005,
                        PropertySubType::None,
                        0.03,
                    ),
                    false,
                    Some(PropertyLiteral::float(0.03)),
                ),
                struct_field(
                    "autoDelay",
                    bounded_pref_float(
                        "autoDelay",
                        "Auto Advance Delay (sec)",
                        "Text Pacing & Reading",
                        12,
                        0.0,
                        10.0,
                        0.1,
                        PropertySubType::None,
                        1.5,
                    ),
                    false,
                    Some(PropertyLiteral::float(1.5)),
                ),
                struct_field(
                    "storyDurationScale",
                    bounded_pref_float(
                        "storyDurationScale",
                        "Story Duration Scale",
                        "Text Pacing & Reading",
                        14,
                        0.0,
                        2.0,
                        0.05,
                        PropertySubType::Multiplier,
                        1.0,
                    ),
                    false,
                    Some(PropertyLiteral::float(1.0)),
                ),
                struct_field(
                    "voiceSpeed",
                    bounded_pref_float(
                        "voiceSpeed",
                        "Voice Speed",
                        "Text Pacing & Reading",
                        16,
                        1.0,
                        3.0,
                        0.05,
                        PropertySubType::Multiplier,
                        1.0,
                    ),
                    false,
                    Some(PropertyLiteral::float(1.0)),
                ),
                struct_field(
                    "syncVoiceSpeed",
                    pref_prop(
                        "syncVoiceSpeed",
                        "Sync Voice Speed",
                        "Text Pacing & Reading",
                        18,
                        None,
                        ValueDomain::Bool,
                    ),
                    false,
                    Some(PropertyLiteral::bool(false)),
                ),
                struct_field(
                    "cutVoiceOnAdvance",
                    pref_prop(
                        "cutVoiceOnAdvance",
                        "Cut Voice On Advance",
                        "Text Pacing & Reading",
                        20,
                        None,
                        ValueDomain::Bool,
                    ),
                    false,
                    Some(PropertyLiteral::bool(false)),
                ),
                struct_field("reading", reading_container_prop, false, None),
                struct_field("characterVoiceVolumes", char_voice_vols_prop, false, None),
            ],
        },
    );

    // 4. Refine root `ProjectSettings` UI metadata while preserving authoritative engine schemas.
    let root_ref = settings_root_schema_ref();
    if let Some(root_struct) = bundle.structs.get_mut(&root_ref) {
        for f in &mut root_struct.fields {
            match f.name.as_str() {
                "canvasSize" => {
                    f.property.meta.label = tr("project_settings.canvas_resolution");
                    f.property.meta.quick_picks = CanvasSizePreset::ALL
                        .into_iter()
                        .filter_map(|preset| {
                            let (w, h) = preset.dimensions()?;
                            Some(quick_pick(
                                preset.label(),
                                PropertyLiteral::Vector(vec![
                                    NumericLiteral::UInt(u64::from(w)),
                                    NumericLiteral::UInt(u64::from(h)),
                                ]),
                            ))
                        })
                        .collect();
                }
                "blendSpace" => {
                    f.property.meta.label = tr("project_settings.blend_space");
                }
                "gamepadNavigation" => {
                    f.property.meta.custom_drawer = Some(CUSTOM_DRAWER_GAMEPAD_NAV.into());
                }
                "localization" => {
                    f.property.meta.custom_drawer = Some(CUSTOM_DRAWER_LOCALIZATION.into());
                }
                "userPreferences" => {
                    f.property.domain = ValueDomain::Struct(user_prefs_id.clone());
                    f.property.empty_container_policy =
                        EmptyContainerPolicy::PruneIfEquivalentToAbsent;
                }
                _ => {}
            }
        }
        if root_struct.field("backgroundsDir").is_none() {
            let prop = pref_prop(
                "backgroundsDir",
                "Backgrounds Directory (Legacy)",
                "Directories",
                103,
                Some("Optional legacy backgrounds directory override."),
                ValueDomain::String,
            );
            root_struct
                .fields
                .push(struct_field("backgroundsDir", prop, false, None));
        }
    }

    bundle
}

fn tab_field_names(tab: SettingsTab) -> &'static [&'static str] {
    match tab {
        SettingsTab::General => &[
            "name",
            "id",
            "icon",
            "canvasSize",
            "blendSpace",
            "rendering",
            "startup",
            "boot",
        ],
        SettingsTab::Directories => &[
            "texturesDir",
            "charactersDir",
            "backgroundsDir",
            "bgmDir",
            "soundeffectsDir",
            "voiceDir",
            "moviesDir",
            "effectsDir",
            "resRoot",
            "fonts",
        ],
        SettingsTab::InputPrinter => &["keyboardFocus", "gamepadNavigation", "printer"],
        SettingsTab::Localization => &["localization"],
        SettingsTab::Preferences => &["userPreferences"],
    }
}

/// Builds the active tab's [`StructInspectorSpec`] directly from `state.session` and `project`.
pub(super) fn build_active_tab_inspector_spec(
    project: &EditorProject,
    state: &mut ProjectSettingsPanelState,
) -> StructInspectorSpec {
    let root_addr = settings_root_address();

    if state.active_tab == SettingsTab::Preferences
        && let Some(prefs_schema) = state
            .session
            .resolve_struct_schema(&StructSchemaRef::from(USER_PREFERENCES_STRUCT_ID))
            .cloned()
    {
        let prefs_addr = root_addr.child(PathSegment::Field("userPreferences".into()));
        return build_struct_inspector_spec(
            project,
            &mut state.session,
            prefs_addr,
            &prefs_schema,
            false,
        );
    }

    let root_ref = settings_root_schema_ref();
    let mut tab_schema = state
        .session
        .resolve_struct_schema(&root_ref)
        .cloned()
        .unwrap_or_else(|| StructSchema {
            id: root_ref,
            public_name: "ProjectSettings".into(),
            domain: ScriptDomain::Data,
            module: Some("settings".into()),
            doc: None,
            semantics: RecordSemantics::Complete,
            empty_container_policy: EmptyContainerPolicy::Preserve,
            fields: Vec::new(),
        });

    let allowed = tab_field_names(state.active_tab);
    tab_schema
        .fields
        .retain(|field| allowed.contains(&field.name.as_str()));

    let mut spec = build_struct_inspector_spec(
        project,
        &mut state.session,
        root_addr.clone(),
        &tab_schema,
        false,
    );

    // Populate true HSON child rows for our Tier-1 custom drawers (`gamepadNavigation` & `localization`).
    for section in &mut spec.form.sections {
        for row in &mut section.rows {
            if row.schema.id == "gamepadNavigation" {
                populate_gamepad_custom_child_rows(project, &mut state.session, row);
            } else if row.schema.id == "localization" {
                populate_localization_custom_child_rows(project, &mut state.session, row);
            }
        }
    }

    spec
}

fn populate_gamepad_custom_child_rows(
    project: &EditorProject,
    session: &mut PropertySession,
    gp_row: &mut UniversalRowSpec,
) {
    gp_row.child_rows.clear();
    if !matches!(
        gp_row.snapshot.value.effective_literal(),
        Some(PropertyLiteral::Record(_))
    ) {
        return;
    }
    let Some(gp_struct) = session
        .resolve_struct_schema(&StructSchemaRef::from("GamepadNavigationSettings"))
        .cloned()
    else {
        return;
    };
    for field in &gp_struct.fields {
        let child_addr = gp_row.address.child(PathSegment::Field(field.name.clone()));
        gp_row.child_rows.push(UniversalRowSpec::from_session(
            project,
            session,
            child_addr,
            field.property.clone(),
        ));
    }
}

fn populate_localization_custom_child_rows(
    project: &EditorProject,
    session: &mut PropertySession,
    loc_row: &mut UniversalRowSpec,
) {
    loc_row.child_rows.clear();
    if loc_row.snapshot.presence != Presence::Explicit
        || !matches!(
            loc_row.snapshot.value.effective_literal(),
            Some(PropertyLiteral::Record(_))
        )
    {
        return;
    }
    let Some(loc_struct) = session
        .resolve_struct_schema(&StructSchemaRef::from("LocalizationSettings"))
        .cloned()
    else {
        return;
    };

    // Extract currently declared language IDs so `original` gets one-click quick picks and
    // `+ Add Item` on `languages` receives a guaranteed unique non-empty default language ID.
    let mut declared_ids: Vec<String> = Vec::new();
    if let Some(PropertyLiteral::Record(map)) = loc_row.snapshot.value.effective_literal()
        && let Some(PropertyLiteral::List(items)) = map.get("languages")
    {
        for item in items {
            if let PropertyLiteral::Record(lm) = item
                && let Some(PropertyLiteral::String(id)) = lm.get("id")
                && !id.trim().is_empty()
            {
                declared_ids.push(id.clone());
            }
        }
    }
    let next_lang_seed = synthesize_next_unique_language_record(&declared_ids);

    for field in &loc_struct.fields {
        let mut prop = field.property.clone();
        if field.name == "original" && !declared_ids.is_empty() {
            prop.meta.quick_picks = declared_ids
                .iter()
                .map(|id| quick_pick(id.clone(), PropertyLiteral::string(id.clone())))
                .collect();
        } else if field.name == "languages"
            && let ValueDomain::List { item, .. } = &mut prop.domain
        {
            item.meta.suggested_value = Some(next_lang_seed.clone());
        }
        let child_addr = loc_row.address.child(PathSegment::Field(field.name.clone()));
        loc_row.child_rows.push(UniversalRowSpec::from_session(
            project,
            session,
            child_addr,
            prop,
        ));
    }
}

fn synthesize_next_unique_language_record(existing_ids: &[String]) -> PropertyLiteral {
    let used: BTreeSet<&str> = existing_ids.iter().map(String::as_str).collect();
    let candidates = [
        ("en", "English"),
        ("ja", "Japanese"),
        ("zh-CN", "Simplified Chinese"),
        ("zh-TW", "Traditional Chinese"),
        ("ko", "Korean"),
        ("fr", "French"),
        ("de", "German"),
        ("es", "Spanish"),
    ];
    let (chosen_id, chosen_name) = candidates
        .into_iter()
        .find(|(id, _)| !used.contains(id))
        .map(|(id, name)| (id.to_owned(), name.to_owned()))
        .unwrap_or_else(|| {
            let mut n = existing_ids.len() + 1;
            loop {
                let candidate = format!("lang_{n}");
                if !used.contains(candidate.as_str()) {
                    break (candidate, format!("Language {n}"));
                }
                n += 1;
            }
        });
    let mut rec = hiraku_script::IndexMap::new();
    rec.insert("id".into(), PropertyLiteral::string(chosen_id));
    rec.insert("name".into(), PropertyLiteral::string(chosen_name));
    PropertyLiteral::Record(rec)
}

/// Synchronizes [`UniversalCatalogResolver`] with `project`'s live textures, fonts, characters,
/// and runnable non-UI story `.hks` scripts whenever project assets or scripts change.
pub(super) fn sync_project_settings_catalog_if_needed(world: &mut World) {
    let needs_sync = {
        let (Some(project), Some(state)) = (
            world.get_resource::<EditorProject>(),
            world.get_resource::<ProjectSettingsPanelState>(),
        ) else {
            return;
        };
        state.last_catalog_workspace.as_deref() != Some(project.workspace_root.as_path())
            || state.last_catalog_assets_revision != project.assets_revision
            || state.last_catalog_script_count != project.documents.len()
    };
    if !needs_sync {
        return;
    }

    let resolver = {
        let project = world.resource::<EditorProject>();
        let mut r = UniversalCatalogResolver::from_editor_project(project);
        let story_scripts = project
            .documents
            .iter()
            .filter(|(_, doc)| !doc.is_ui_script)
            .map(|(path, _)| crate::ui::universal_inspector::CatalogPickerEntry::simple(path.clone()))
            .collect();
        r.insert_asset_entries(hiraku_schema::AssetKind::Script, story_scripts);
        r
    };
    let (ws, assets_rev, doc_len) = {
        let project = world.resource::<EditorProject>();
        (
            project.workspace_root.clone(),
            project.assets_revision,
            project.documents.len(),
        )
    };
    world.insert_resource(resolver);
    if let Some(mut state) = world.get_resource_mut::<ProjectSettingsPanelState>() {
        state.last_catalog_workspace = Some(ws);
        state.last_catalog_assets_revision = assets_rev;
        state.last_catalog_script_count = doc_len;
    }
}
