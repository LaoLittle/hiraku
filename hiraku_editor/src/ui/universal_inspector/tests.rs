//! Headless Bevy ECS `World` UI tests for Layers 3 & 4 of Hiraku's Universal Inspector
//! (`PropertyRowShell`, 5-tier `PropertyDrawerRegistry`, semantic/atomic/structural/Tier-5
//! drawers, focus/scrub/popover-safe reconciliation, `InvocationInspector`, `StructInspector`,
//! and `StatementFrame`).

use bevy::{
    camera::NormalizedRenderTarget,
    input_focus::{FocusCause, InputFocus},
    picking::{
        backend::HitData,
        events::{Pointer, PointerDrag, PointerDragStart, PointerPress},
        pointer::{Location, PointerButton, PointerId},
    },
    prelude::*,
    text::{EditableText, FontWeight},
    ui::{Checked, InteractionDisabled},
    ui_widgets::Activate,
};
use hiraku_petals::{
    CollapsibleSection, ColorChannelDriverBadge, ColorPanelChange, ColorPanelPopover,
    ColorSwatchDriverDot, Dropdown, FORM_ROW_INACTIVE_OPACITY, FormRow, FormRowDriverToggle,
    FormRowOverrideBar, FormRowRevertButton, FormRowState, PetalsColorPanelLocks,
    PetalsColorSwatch, PetalsColorSwatchState, PetalsScalarParts, ScalarDragState, ScalarEditMode,
    ScalarInputConfig, ScalarPrefixAccent, ScalarValueChange, SegmentChip, is_scalar_input_active,
};
use hiraku_schema::{
    ArgProjection, AssetKind, CallableKey, CallableRole, CatalogDomain, ColorEncoding,
    ConditionExpr, ConditionValue, DurationSyntax, EmptyContainerPolicy, EnumSchema, EnumSchemaRef,
    EnumVariantSchema, ExpressionMode, FluentCardinality, FluentModifierSchema, InvocationSchema,
    InvocationVariantSchema, NumericLiteral, NumericPolicy, NumericRange, ParamDecl, ParamId,
    ParamNames, ParameterOmission, PluginSchemaBundle, ProjectedProperty, PropertyLiteral,
    PropertySchema, PropertySubType, PropertyUnit, RecordSemantics, RelativePropPath, ScalarKind,
    ScopedCatalogQuery, ScriptDomain, SignatureKey, StructFieldSchema, StructSchema,
    StructSchemaRef, TruthValue, ValueDomain,
};
use hiraku_script::Span;

use crate::model::universal_inspector::{
    ChannelMask, ChannelRead, DocumentId, EditAnchor, InteractionToken, LeafWrite,
    OrderedListItemSnapshot, OverrideState, PathSegment, Presence, PropertyAddress,
    PropertyCapabilities, PropertyPath, PropertySnapshot, ReadValue, RevertSemantics, SessionId,
    StableItemId, TargetId,
};
use crate::ui::widgets::EditorWidgetsPlugin;

use super::*;

#[derive(Resource, Default, Debug)]
struct RecordedEdits(Vec<UniversalPropertyEdited>);

#[derive(Resource, Default, Debug)]
struct RecordedJumps(Vec<UniversalJumpToSourceRequested>);

#[derive(Resource, Default, Debug)]
struct RecordedAddModifiers(Vec<UniversalAddModifierRequested>);

#[derive(Resource, Default, Debug)]
struct RecordedAwaits(Vec<UniversalAwaitToggled>);

#[derive(Resource, Default, Debug)]
struct RecordedStatementActions(Vec<UniversalStatementActionRequested>);

fn setup_app() -> (App, Entity) {
    let mut app = App::new();
    app.add_plugins((EditorWidgetsPlugin, UniversalInspectorPlugin))
        .init_resource::<RecordedEdits>()
        .init_resource::<RecordedJumps>()
        .init_resource::<RecordedAddModifiers>()
        .init_resource::<RecordedAwaits>()
        .init_resource::<RecordedStatementActions>()
        .init_resource::<ButtonInput<KeyCode>>();

    let root = app
        .world_mut()
        .spawn(Node::default())
        .observe(
            |ev: On<UniversalPropertyEdited>, mut log: ResMut<RecordedEdits>| {
                log.0.push((*ev).clone());
            },
        )
        .observe(
            |ev: On<UniversalJumpToSourceRequested>, mut log: ResMut<RecordedJumps>| {
                log.0.push((*ev).clone());
            },
        )
        .observe(
            |ev: On<UniversalAddModifierRequested>, mut log: ResMut<RecordedAddModifiers>| {
                log.0.push((*ev).clone());
            },
        )
        .observe(
            |ev: On<UniversalAwaitToggled>, mut log: ResMut<RecordedAwaits>| {
                log.0.push((*ev).clone());
            },
        )
        .observe(
            |ev: On<UniversalStatementActionRequested>,
             mut log: ResMut<RecordedStatementActions>| {
                log.0.push((*ev).clone());
            },
        )
        .id();

    (app, root)
}

fn test_address(prop: &str) -> PropertyAddress {
    PropertyAddress::new(
        DocumentId::new("scripts/ch01.hks"),
        TargetId::hks_invocation(
            CallableKey::global(ScriptDomain::Story, "char"),
            0..42,
        ),
        PropertyPath::modifier(prop),
    )
}

fn literal_snapshot(lit: PropertyLiteral, raw: Option<&str>) -> PropertySnapshot {
    PropertySnapshot {
        value: ReadValue::Literal {
            value: lit,
            raw_spelling: raw.map(str::to_owned),
        },
        presence: Presence::Explicit,
        override_state: OverrideState::ExplicitOverride {
            revert: RevertSemantics::RemoveFluentModifier {
                method: "prop".into(),
            },
        },
        capabilities: PropertyCapabilities {
            can_write: true,
            can_revert: true,
            allow_driver: true,
            expression_modes: vec![
                ExpressionMode::Immediate,
                ExpressionMode::ReactiveGetter,
                ExpressionMode::ReactiveBinding,
            ],
            ..Default::default()
        },
        diagnostics: Vec::new(),
        anchor: Some(EditAnchor::new(
            7,
            SignatureKey::new("sig"),
            Span::new_with_end(10, 24),
        )),
    }
}

fn test_schema_catalog() -> SchemaCatalog {
    let mut bundle = PluginSchemaBundle::new("test_bundle", "1.0.0");
    bundle.enums.insert(
        EnumSchemaRef::new("BlendSpace"),
        EnumSchema {
            id: EnumSchemaRef::new("BlendSpace"),
            public_name: "BlendSpace".into(),
            domain: ScriptDomain::Data,
            module: None,
            doc: None,
            variants: vec![
                EnumVariantSchema::unit("linear", "Linear"),
                EnumVariantSchema::unit("srgb", "sRGB"),
            ],
        },
    );
    bundle.enums.insert(
        EnumSchemaRef::new("UiOffset"),
        EnumSchema {
            id: EnumSchemaRef::new("UiOffset"),
            public_name: "UiOffset".into(),
            domain: ScriptDomain::Ui,
            module: None,
            doc: None,
            variants: vec![
                EnumVariantSchema {
                    name: "abs".into(),
                    label: "Abs (px)".into(),
                    doc: None,
                    payload: vec![
                        PropertySchema::new("x", ValueDomain::Float),
                        PropertySchema::new("y", ValueDomain::Float),
                    ],
                },
                EnumVariantSchema {
                    name: "rel".into(),
                    label: "Rel (%)".into(),
                    doc: None,
                    payload: vec![
                        PropertySchema::new("x", ValueDomain::Float),
                        PropertySchema::new("y", ValueDomain::Float),
                    ],
                },
            ],
        },
    );
    bundle.structs.insert(
        StructSchemaRef::new("InputPermissions"),
        StructSchema {
            id: StructSchemaRef::new("InputPermissions"),
            public_name: "InputPermissions".into(),
            domain: ScriptDomain::Story,
            module: None,
            doc: None,
            semantics: RecordSemantics::ReplaceWithDefaults,
            empty_container_policy: EmptyContainerPolicy::Preserve,
            fields: vec![StructFieldSchema {
                name: "advance".into(),
                property: PropertySchema::new("advance", ValueDomain::Bool),
                required: false,
                default_const: Some(PropertyLiteral::Bool(true)),
            }],
        },
    );
    SchemaCatalog::new(vec![bundle])
}

fn mount_single_row(
    world: &mut World,
    root: Entity,
    generation: u64,
    spec: UniversalRowSpec,
    schemas: SchemaCatalog,
) -> Entity {
    mount_or_reconcile_universal_form(
        world,
        root,
        UniversalFormSpec {
            form_generation: generation,
            sections: vec![UniversalSectionSpec::flat("main", vec![spec.clone()])],
            schemas,
        },
    );
    world.flush();
    world.get::<UniversalFormState>(root).unwrap().rows[&spec.address]
}

fn collect_descendants(world: &World, root: Entity) -> Vec<Entity> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(e) = stack.pop() {
        out.push(e);
        if let Some(children) = world.get::<Children>(e) {
            stack.extend(children.iter().rev());
        }
    }
    out
}

fn noop_custom_drawer(
    _world: &mut World,
    _slot: Entity,
    _spec: &UniversalRowSpec,
    _binding: &UniversalControlBinding,
    _ctx: &mut DrawerMountContext<'_>,
) {
}

#[test]
fn five_tier_drawer_registry_resolves_all_five_tiers_deterministically() {
    let mut registry = PropertyDrawerRegistry::new();
    registry.register_custom_drawer("hiraku.character_layer_matrix", noop_custom_drawer);
    let schemas = test_schema_catalog();
    let snap = literal_snapshot(PropertyLiteral::int(1), Some("1"));

    // Tier 1: Registered custom drawer ID.
    let mut p_custom = PropertySchema::new("layers", ValueDomain::String);
    p_custom.meta.custom_drawer = Some("hiraku.character_layer_matrix".into());
    assert_eq!(
        registry.resolve(&p_custom, &snap, &schemas),
        DrawerTier::Tier1Custom("hiraku.character_layer_matrix".into())
    );
    assert_eq!(
        registry.resolve(&p_custom, &snap, &schemas).tier_number(),
        1
    );

    // Tier 5: Unregistered external plugin custom drawer NEVER falls through to destructively flatten!
    let mut p_unknown_plugin = PropertySchema::new("curve", ValueDomain::String);
    p_unknown_plugin.meta.custom_drawer = Some("live2d.custom_motion_curve".into());
    assert_eq!(
        registry.resolve(&p_unknown_plugin, &snap, &schemas),
        DrawerTier::Tier5SafeFallback(FallbackReason::UnregisteredCustomDrawer(
            "live2d.custom_motion_curve".into()
        ))
    );
    assert_eq!(
        registry
            .resolve(&p_unknown_plugin, &snap, &schemas)
            .tier_number(),
        5
    );

    // Tier 2: Semantic `(ValueDomain, PropertySubType)` matches.
    let mut p_color = PropertySchema::new("tint", ValueDomain::Color);
    p_color.subtype = PropertySubType::ColorSrgb {
        alpha: true,
        encoding: ColorEncoding::Byte255,
    };
    assert_eq!(
        registry.resolve(&p_color, &snap, &schemas),
        DrawerTier::Tier2Semantic(SemanticDrawerKind::Color {
            linear: false,
            hdr: false,
            alpha: true,
            encoding: ColorEncoding::Byte255,
        })
    );

    let mut p_asset = PropertySchema::new("bg", ValueDomain::String);
    p_asset.subtype = PropertySubType::AssetPath(AssetKind::Texture);
    assert_eq!(
        registry.resolve(&p_asset, &snap, &schemas),
        DrawerTier::Tier2Semantic(SemanticDrawerKind::AssetPicker(AssetKind::Texture))
    );

    let mut p_scoped = PropertySchema::new("pose", ValueDomain::String);
    p_scoped.subtype = PropertySubType::ScopedCatalog(ScopedCatalogQuery::CharacterPose {
        actor_source: RelativePropPath::new("../name"),
    });
    assert_eq!(
        registry.resolve(&p_scoped, &snap, &schemas).tier_number(),
        2
    );

    let mut p_dur = PropertySchema::new("time", ValueDomain::Float);
    p_dur.subtype = PropertySubType::DurationSec {
        literal_syntax: DurationSyntax::HksSuffixed,
    };
    assert_eq!(
        registry.resolve(&p_dur, &snap, &schemas),
        DrawerTier::Tier2Semantic(SemanticDrawerKind::Duration {
            literal_syntax: DurationSyntax::HksSuffixed,
        })
    );

    // Tier 3: Atomic `ValueDomain` matches (`Bool`, `Int`, `Float`, `String`, unit `Enum`).
    assert_eq!(
        registry.resolve(
            &PropertySchema::new("b", ValueDomain::Bool),
            &snap,
            &schemas
        ),
        DrawerTier::Tier3Atomic(AtomicDrawerKind::Bool)
    );
    assert_eq!(
        registry.resolve(
            &PropertySchema::new("blend", ValueDomain::Enum(EnumSchemaRef::new("BlendSpace"))),
            &snap,
            &schemas
        ),
        DrawerTier::Tier3Atomic(AtomicDrawerKind::UnitEnum(EnumSchemaRef::new("BlendSpace")))
    );

    // Tier 4: Structural recursive drawers (`Struct`, `List`, `Map`, `Optional`, `Union`, payload `Enum`).
    assert_eq!(
        registry.resolve(
            &PropertySchema::new(
                "perms",
                ValueDomain::Struct(StructSchemaRef::new("InputPermissions"))
            ),
            &snap,
            &schemas
        ),
        DrawerTier::Tier4Structural(StructuralDrawerKind::Struct(StructSchemaRef::new(
            "InputPermissions"
        )))
    );
    assert_eq!(
        registry.resolve(
            &PropertySchema::new("offset", ValueDomain::Enum(EnumSchemaRef::new("UiOffset"))),
            &snap,
            &schemas
        ),
        DrawerTier::Tier4Structural(StructuralDrawerKind::PayloadEnum(EnumSchemaRef::new(
            "UiOffset"
        )))
    );
    assert_eq!(
        registry
            .resolve(
                &PropertySchema::new(
                    "opt",
                    ValueDomain::Optional(Box::new(PropertySchema::new("x", ValueDomain::Int)))
                ),
                &snap,
                &schemas
            )
            .tier_number(),
        4
    );

    // Tier 5: Complex uneditable expression (`!can_write` + `ReadValue::Invalid`).
    let mut uneditable_snap = snap.clone();
    uneditable_snap.capabilities.can_write = false;
    uneditable_snap.capabilities.read_only_reason = Some("Macro call cannot be flattened".into());
    uneditable_snap.value = ReadValue::Invalid {
        raw_text: "computeComplexPatch(a, b)".into(),
        message: "Unsupported expression".into(),
    };
    assert_eq!(
        registry
            .resolve(
                &PropertySchema::new("raw", ValueDomain::String),
                &uneditable_snap,
                &schemas
            )
            .tier_number(),
        5
    );
}

#[test]
fn tier5_unknown_plugin_custom_drawer_protects_source_and_emits_jump_to_source() {
    let (mut app, root) = setup_app();
    let mut schema = PropertySchema::new("customRig", ValueDomain::String);
    schema.meta.label = "Live2D Rig Matrix".into();
    schema.meta.custom_drawer = Some("live2d.rig_matrix_v2".into());

    let addr = test_address("customRig");
    let snap = literal_snapshot(
        PropertyLiteral::string("rig_blob"),
        Some("live2d.rigMatrix(0.4, blinkWeight)"),
    );
    let expected_anchor = snap.anchor.clone();
    let row_ent = mount_single_row(
        app.world_mut(),
        root,
        1,
        UniversalRowSpec::new(addr.clone(), schema, snap),
        test_schema_catalog(),
    );

    let w = app.world_mut();
    let chrome = w.get::<UniversalRowChromeState>(row_ent).unwrap();
    assert_eq!(
        chrome.active_tier,
        Some(DrawerTier::Tier5SafeFallback(
            FallbackReason::UnregisteredCustomDrawer("live2d.rig_matrix_v2".into())
        ))
    );

    // Verify ZERO `EditableText` controls exist in the value slot (cannot overwrite plugin source!).
    let slot_desc = collect_descendants(w, chrome.value_slot);
    assert!(
        slot_desc
            .iter()
            .all(|&e| w.get::<EditableText>(e).is_none()),
        "Tier-5 safe fallback must never mount an EditableText that could flatten plugin source"
    );

    let fallback_ent = slot_desc
        .iter()
        .copied()
        .find(|&e| w.get::<Tier5SafeFallbackWidget>(e).is_some())
        .expect("mounted Tier5SafeFallbackWidget");
    assert_eq!(
        w.get::<Tier5SafeFallbackWidget>(fallback_ent)
            .unwrap()
            .preview_text,
        "live2d.rigMatrix(0.4, blinkWeight)"
    );

    let jump_btn = slot_desc
        .iter()
        .copied()
        .find(|&e| w.get::<Tier5JumpToSourceButton>(e).is_some())
        .expect("mounted Tier5JumpToSourceButton");
    w.trigger(Activate { entity: jump_btn });
    w.flush();

    let jumps = &w.resource::<RecordedJumps>().0;
    assert_eq!(jumps.len(), 1);
    assert_eq!(jumps[0].address, addr);
    assert_eq!(jumps[0].anchor, expected_anchor);
    assert!(w.resource::<RecordedEdits>().0.is_empty());
}

#[test]
fn property_row_shell_kleene_three_valued_conditions_and_override_driver_chrome() {
    let (mut app, root) = setup_app();
    let addr = test_address("easing");

    let mut easing_schema = PropertySchema::new("easing", ValueDomain::String);
    easing_schema.meta.label = "Easing".into();
    easing_schema.meta.allow_driver = true;
    easing_schema.meta.visible_when = Some(ConditionExpr::IsSet(RelativePropPath::new("../time")));
    easing_schema.meta.active_when =
        Some(ConditionExpr::gt_f64(RelativePropPath::new("../time"), 0.0));
    easing_schema.meta.enabled_when = Some(ConditionExpr::Eq(
        RelativePropPath::new("../locked"),
        PropertyLiteral::Bool(false),
    ));

    let mut snap = literal_snapshot(PropertyLiteral::string("quadOut"), Some(".quadOut"));
    snap.override_state = OverrideState::ExplicitOverride {
        revert: RevertSemantics::RemoveFluentModifier {
            method: "easing".into(),
        },
    };

    // Case 1: `../time` is driven (`fx: dynamicDuration`) -> `visible_when` is `True` (is_set=Some(true)),
    // `active_when` (> 0) is `TruthValue::Unknown`, and suppose `visible_when` on `../dynamicGate`
    // is `TruthValue::Unknown` (is_set=None): row MUST stay visible with runtime info badge & tooltip!
    let mut unknown_vis_schema = easing_schema.clone();
    unknown_vis_schema.meta.visible_when =
        Some(ConditionExpr::gt_f64(RelativePropPath::new("../time"), 0.0));
    let spec_unknown = UniversalRowSpec::new(addr.clone(), unknown_vis_schema, snap.clone())
        .evaluate_conditions_with(|rel| match rel.as_str() {
            "../time" => ConditionValue::driven(),
            "../locked" => ConditionValue::Known(PropertyLiteral::Bool(false)),
            _ => ConditionValue::unset(),
        });
    assert_eq!(spec_unknown.conditions.visible, TruthValue::Unknown);
    assert_eq!(spec_unknown.conditions.active, TruthValue::Unknown);

    let row_ent = mount_single_row(
        app.world_mut(),
        root,
        1,
        spec_unknown,
        test_schema_catalog(),
    );
    {
        let w = app.world();
        assert_eq!(
            w.get::<Node>(row_ent).unwrap().display,
            Display::Flex,
            "TruthValue::Unknown on visible_when MUST keep row visible (Astra §9.1)"
        );
        let tip = &w.get::<UniversalTooltip>(row_ent).unwrap().0;
        assert!(
            tip.contains("runtime expression"),
            "expected runtime dependency tooltip, got: {tip}"
        );
        let chrome = w.get::<UniversalRowChromeState>(row_ent).unwrap();
        assert!(chrome.unknown_badge.is_some());
        assert!(!chrome.inactive_dimmed);

        // Verify 2px Unity Override accent bar, bold label, and descriptive Revert tooltip.
        let form_row = *w.get::<FormRow>(row_ent).unwrap();
        assert_eq!(
            w.get::<FormRowState>(row_ent).unwrap().override_indicator,
            true
        );
        assert_eq!(
            w.get::<Node>(form_row.override_bar).unwrap().display,
            Display::Flex
        );
        assert!(w.get::<FormRowOverrideBar>(form_row.override_bar).is_some());
        assert_eq!(
            w.get::<TextFont>(form_row.label).unwrap().weight,
            FontWeight::BOLD
        );
        let rev_btn = chrome.revert_button.expect("mounted revert button");
        assert!(w.get::<FormRowRevertButton>(rev_btn).is_some());
        assert_eq!(
            w.get::<UniversalTooltip>(rev_btn).unwrap().0,
            "Revert: Remove .easing(...) modifier"
        );
    }

    // Case 2: `../time == 0.0` -> `active_when` is `TruthValue::False`:
    // Row dims to `FORM_ROW_INACTIVE_OPACITY` (`0.55`) while keeping child controls INTERACTIVE!
    let spec_inactive = UniversalRowSpec::new(addr.clone(), easing_schema.clone(), snap.clone())
        .evaluate_conditions_with(|rel| match rel.as_str() {
            "../time" => ConditionValue::Known(PropertyLiteral::float(0.0)),
            "../locked" => ConditionValue::Known(PropertyLiteral::Bool(false)),
            _ => ConditionValue::unset(),
        });
    assert_eq!(spec_inactive.conditions.visible, TruthValue::True);
    assert_eq!(spec_inactive.conditions.active, TruthValue::False);
    assert_eq!(spec_inactive.conditions.enabled, TruthValue::True);

    let row_ent = mount_single_row(
        app.world_mut(),
        root,
        2,
        spec_inactive,
        test_schema_catalog(),
    );
    {
        let w = app.world();
        let row_state = w.get::<FormRowState>(row_ent).unwrap();
        assert!(row_state.inactive_dimmed);
        let form_row = *w.get::<FormRow>(row_ent).unwrap();
        let bar_alpha = w
            .get::<BackgroundColor>(form_row.override_bar)
            .unwrap()
            .0
            .alpha();
        assert!(
            (bar_alpha - FORM_ROW_INACTIVE_OPACITY).abs() < 0.02,
            "expected ~0.55 dimmed alpha, got {bar_alpha}"
        );
        let chrome = w.get::<UniversalRowChromeState>(row_ent).unwrap();
        let input_ent = collect_descendants(w, chrome.value_slot)
            .into_iter()
            .find(|&e| w.get::<EditableText>(e).is_some())
            .expect("mounted text input");
        assert!(
            w.get::<InteractionDisabled>(input_ent).is_none(),
            "active_when == False MUST keep controls interactive for pre-configuration!"
        );
    }

    // Case 3: `visible_when == False` hides the row (`Display::None`).
    let spec_hidden = UniversalRowSpec::new(addr.clone(), easing_schema.clone(), snap.clone())
        .evaluate_conditions_with(|rel| match rel.as_str() {
            "../time" => ConditionValue::unset(),
            "../locked" => ConditionValue::Known(PropertyLiteral::Bool(false)),
            _ => ConditionValue::unset(),
        });
    assert_eq!(spec_hidden.conditions.visible, TruthValue::False);
    let row_ent = mount_single_row(app.world_mut(), root, 3, spec_hidden, test_schema_catalog());
    assert_eq!(
        app.world().get::<Node>(row_ent).unwrap().display,
        Display::None
    );

    // Case 4: `enabled_when == False` disables child controls (`InteractionDisabled`).
    let spec_disabled = UniversalRowSpec::new(addr.clone(), easing_schema.clone(), snap.clone())
        .evaluate_conditions_with(|rel| match rel.as_str() {
            "../time" => ConditionValue::Known(PropertyLiteral::float(0.3)),
            "../locked" => ConditionValue::Known(PropertyLiteral::Bool(true)),
            _ => ConditionValue::unset(),
        });
    let row_ent = mount_single_row(
        app.world_mut(),
        root,
        4,
        spec_disabled,
        test_schema_catalog(),
    );
    {
        let w = app.world();
        let chrome = w.get::<UniversalRowChromeState>(row_ent).unwrap();
        let input_ent = collect_descendants(w, chrome.value_slot)
            .into_iter()
            .find(|&e| w.get::<EditableText>(e).is_some())
            .unwrap();
        assert!(w.get::<InteractionDisabled>(input_ent).is_some());
    }

    // Case 5: Whole-property `Driven` (`ExpressionMode::ReactiveGetter`) & toggling `fx` off
    // restores cached pre-driver literal from `SessionDraftCache`.
    let mut driven_snap = snap;
    driven_snap.value = ReadValue::Driven {
        expr_source: "{ selectedCurve }".into(),
        mode: ExpressionMode::ReactiveGetter,
        inferred_type_ok: true,
    };
    let spec_driven = UniversalRowSpec::new(addr.clone(), easing_schema, driven_snap)
        .with_cached_pre_driver(Some(PropertyLiteral::string("cubicOut")));
    let row_ent = mount_single_row(app.world_mut(), root, 5, spec_driven, test_schema_catalog());
    let (fx_btn, rev_btn) = {
        let w = app.world();
        let chrome = w.get::<UniversalRowChromeState>(row_ent).unwrap();
        assert!(chrome.is_whole_driven);
        let fx = chrome.driver_toggle.expect("mounted fx toggle");
        assert!(w.get::<FormRowDriverToggle>(fx).unwrap().active);
        let mode_chip = chrome.driven_mode_chip.expect("mounted mode chip");
        assert_eq!(
            w.get::<UniversalDrivenModeChip>(mode_chip)
                .unwrap()
                .current_mode,
            ExpressionMode::ReactiveGetter
        );
        (fx, chrome.revert_button.unwrap())
    };

    app.world_mut().trigger(Activate { entity: fx_btn });
    app.world_mut().trigger(Activate { entity: rev_btn });
    app.world_mut().flush();

    let edits = &app.world().resource::<RecordedEdits>().0;
    assert_eq!(edits.len(), 2);
    assert_eq!(
        edits[0].action,
        UniversalPropertyAction::Write(LeafWrite::ClearDriver {
            channel: None,
            restore_literal: PropertyLiteral::string("cubicOut"),
        })
    );
    assert_eq!(edits[1].action, UniversalPropertyAction::RevertToDefault);
}

#[test]
fn single_row_scoped_catalog_picker_resolves_sibling_actor_and_opens_searchable_dropdown() {
    let (mut app, root) = setup_app();
    {
        let mut catalog = app.world_mut().resource_mut::<UniversalCatalogResolver>();
        let akari_poses = [
            "neutral",
            "smile",
            "wink",
            "surprised",
            "blush",
            "sad",
            "angry",
            "thinking",
            "sleepy",
        ]
        .into_iter()
        .map(CatalogPickerEntry::simple)
        .collect();
        catalog.insert_character_poses("akari", akari_poses);
        catalog.insert_character_poses("yuki", vec![CatalogPickerEntry::simple("stoic")]);
    }

    let mut pose_schema = PropertySchema::new("pose", ValueDomain::String);
    pose_schema.meta.label = "Pose".into();
    pose_schema.subtype = PropertySubType::ScopedCatalog(ScopedCatalogQuery::CharacterPose {
        actor_source: RelativePropPath::new("../name"),
    });

    let addr = test_address("pose");
    let snap = literal_snapshot(PropertyLiteral::string("smile"), Some("\"smile\""));
    let spec = UniversalRowSpec::new(addr.clone(), pose_schema, snap)
        .with_sibling_value("../name", PropertyLiteral::string("akari"));

    let row_ent = mount_single_row(app.world_mut(), root, 1, spec, test_schema_catalog());

    // Strictly ONE FormRow in the entire tree — zero duplicate `*Picker` second rows!
    let all_form_rows: Vec<Entity> = app
        .world_mut()
        .query::<Entity>()
        .iter(app.world())
        .filter(|&e| app.world().get::<FormRow>(e).is_some())
        .collect();
    assert_eq!(
        all_form_rows,
        vec![row_ent],
        "ScopedCatalog / AssetPath picker MUST render in a single FormRow"
    );

    let slot = app
        .world()
        .get::<UniversalRowChromeState>(row_ent)
        .unwrap()
        .value_slot;
    let desc = collect_descendants(app.world(), slot);
    assert!(
        desc.iter()
            .any(|&e| app.world().get::<CatalogPreviewBadge>(e).is_some()),
        "expected preview icon badge"
    );
    let text_input = desc
        .iter()
        .copied()
        .find(|&e| app.world().get::<CatalogPickerTextInput>(e).is_some())
        .expect("expected direct editable CatalogPickerTextInput");
    assert_eq!(
        app.world()
            .get::<EditableText>(text_input)
            .unwrap()
            .value()
            .to_string(),
        "smile"
    );

    let trigger = desc
        .iter()
        .copied()
        .find(|&e| app.world().get::<CatalogPickerDropdownTrigger>(e).is_some())
        .expect("expected CatalogPickerDropdownTrigger");
    let trig_data = app
        .world()
        .get::<CatalogPickerDropdownTrigger>(trigger)
        .unwrap();
    assert_eq!(
        trig_data.options.len(),
        9,
        "must resolve akari's 9 poses rather than yuki's poses"
    );

    // Click dropdown button -> spawns `Dropdown` overlay with live search filter (`9 >= 8`).
    app.world_mut().trigger(Activate { entity: trigger });
    app.world_mut().flush();

    let dropdown = *app
        .world_mut()
        .query::<&Dropdown>()
        .single(app.world())
        .expect("dropdown overlay opened");
    assert!(
        dropdown.filter.is_some(),
        "dropdown with >= 8 options must mount live search filter"
    );

    // Select `"wink"` from the dropdown -> commits `SetLiteral(String("wink"))`.
    app.world_mut().trigger(hiraku_petals::DropdownSelected {
        entity: dropdown.root,
        option_id: "wink".into(),
    });
    app.world_mut().flush();

    let edits = &app.world().resource::<RecordedEdits>().0;
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0].address, addr);
    assert!(edits[0].committed);
    assert_eq!(
        edits[0].action,
        UniversalPropertyAction::Write(LeafWrite::SetLiteral(PropertyLiteral::string("wink")))
    );
}

#[test]
fn color_drawer_protects_driven_channel_pill_and_routes_masked_set_channels_plus_hdr_bounds() {
    let (mut app, root) = setup_app();
    let addr = test_address("tint");

    let mut tint_schema = PropertySchema::new("tint", ValueDomain::Color);
    tint_schema.meta.label = "Tint".into();
    tint_schema.meta.allow_driver = true;
    tint_schema.subtype = PropertySubType::ColorSrgb {
        alpha: true,
        encoding: ColorEncoding::Byte255,
    };

    // `.tint(255, 128, 64, fadeAlpha)`: RGB literal bytes, Alpha driven by `fadeAlpha`.
    let snap = PropertySnapshot {
        value: ReadValue::Composite {
            channels: vec![
                ChannelRead::literal_int(255, "255"),
                ChannelRead::literal_int(128, "128"),
                ChannelRead::literal_int(64, "64"),
                ChannelRead::Driven {
                    expr_source: "fadeAlpha".into(),
                    mode: ExpressionMode::Immediate,
                },
            ],
        },
        presence: Presence::Explicit,
        override_state: OverrideState::ExplicitOverride {
            revert: RevertSemantics::RemoveFluentModifier {
                method: "tint".into(),
            },
        },
        capabilities: PropertyCapabilities {
            can_write: true,
            can_revert: true,
            allow_driver: true,
            writable_channels: ChannelMask::RGB,
            ..Default::default()
        },
        diagnostics: Vec::new(),
        anchor: None,
    };

    let mut spec = UniversalRowSpec::new(addr.clone(), tint_schema, snap);
    spec.cached_channel_pre_drivers[3] = Some(PropertyLiteral::int(200));
    let row_ent = mount_single_row(app.world_mut(), root, 1, spec, test_schema_catalog());

    let (swatch_ent, alpha_fx_toggle) = {
        let w = app.world();
        let slot = w
            .get::<UniversalRowChromeState>(row_ent)
            .unwrap()
            .value_slot;
        let desc = collect_descendants(w, slot);

        // 1. Swatch displays purple `has_driven_channel` corner dot!
        let swatch = desc
            .iter()
            .copied()
            .find(|&e| w.get::<PetalsColorSwatch>(e).is_some())
            .expect("mounted PetalsColorSwatch");
        assert!(w.get::<PetalsColorSwatchState>(swatch).unwrap().has_driven_channel);
        let dot = desc
            .iter()
            .copied()
            .find(|&e| w.get::<ColorSwatchDriverDot>(e).is_some())
            .expect("mounted ColorSwatchDriverDot");
        assert_eq!(w.get::<Node>(dot).unwrap().display, Display::Flex);

        // 2. Inline controls: 3 neutral integer `PetalsScalarInput`s (R, G, B) + 1 locked purple
        //    `ColorChannelDriverBadge` for `A: fx(fadeAlpha)` + 4 per-channel `ChannelDriverToggle`s!
        let scalars: Vec<&ScalarInputConfig> = desc
            .iter()
            .filter_map(|&e| w.get::<ScalarInputConfig>(e))
            .collect();
        assert_eq!(scalars.len(), 3, "Alpha channel is driven so only R/G/B scalars mount");
        for cfg in &scalars {
            assert!(cfg.effective_is_integer());
            assert_eq!(cfg.effective_hard_min(), Some(0.0));
            assert_eq!(cfg.effective_hard_max(), Some(255.0));
            assert_eq!(cfg.prefix_accent, None, "R/G/B prefixes must stay neutral gray");
        }

        let badges: Vec<&ColorChannelDriverBadge> = desc
            .iter()
            .filter_map(|&e| w.get::<ColorChannelDriverBadge>(e))
            .collect();
        assert_eq!(badges.len(), 1);
        assert_eq!(badges[0].channel, 3);
        assert_eq!(badges[0].expression, "fadeAlpha");

        let ch_toggles: Vec<(Entity, &ChannelDriverToggle)> = desc
            .iter()
            .filter_map(|&e| w.get::<ChannelDriverToggle>(e).map(|t| (e, t)))
            .collect();
        assert_eq!(ch_toggles.len(), 4);
        let alpha_tog = ch_toggles
            .iter()
            .find(|(_, t)| t.channel == 3 && t.currently_driven)
            .unwrap()
            .0;

        (swatch, alpha_tog)
    };

    // 3. Open `ColorPanelPopover` and emit `ColorPanelChange` attempting `0b1111`:
    //    `locked_channels` & `unlocked_mask` MUST mask out bit 3 (`fadeAlpha`) -> `ChannelMask::RGB`!
    app.world_mut().trigger(Activate { entity: swatch_ent });
    app.world_mut().flush();

    let panel_ent = app
        .world_mut()
        .query::<&ColorPanelPopover>()
        .single(app.world())
        .expect("spawned ColorPanelPopover")
        .color_panel;
    assert_eq!(
        app.world()
            .get::<PetalsColorPanelLocks>(panel_ent)
            .unwrap()
            .locked_channels,
        [None, None, None, Some("fadeAlpha".into())]
    );

    app.world_mut().trigger(ColorPanelChange {
        entity: panel_ent,
        rgba: [64.0 / 255.0, 192.0 / 255.0, 1.0, 0.2],
        changed_mask: 0b1111,
        committed: true,
    });
    app.world_mut().flush();

    {
        let edits = &app.world().resource::<RecordedEdits>().0;
        assert_eq!(edits.len(), 1);
        let UniversalPropertyAction::Write(LeafWrite::SetChannels(ref ch_edit)) = edits[0].action
        else {
            panic!("expected SetChannels, got {:?}", edits[0].action);
        };
        assert_eq!(
            ch_edit.changed_mask,
            ChannelMask::RGB,
            "locked alpha channel MUST be excluded from changed_mask"
        );
        assert_eq!(
            &ch_edit.values[0..3],
            &[
                NumericLiteral::Int(64),
                NumericLiteral::Int(192),
                NumericLiteral::Int(255)
            ]
        );
    }

    // 4. Per-channel `fx` toggle on channel 3 restores cached channel literal `200`!
    app.world_mut().trigger(Activate {
        entity: alpha_fx_toggle,
    });
    app.world_mut().flush();
    assert_eq!(
        app.world().resource::<RecordedEdits>().0.last().unwrap().action,
        UniversalPropertyAction::Write(LeafWrite::ClearDriver {
            channel: Some(3),
            restore_literal: PropertyLiteral::int(200),
        })
    );

    // 5. Verify `ColorLinear { alpha: false, hdr: true, encoding: Float01 }` keeps soft 0..1 and unbounded hard max!
    let (_, hdr_root) = setup_app();
    let mut hdr_schema = PropertySchema::new("lightColor", ValueDomain::Color);
    hdr_schema.subtype = PropertySubType::ColorLinear {
        alpha: false,
        hdr: true,
        encoding: ColorEncoding::Float01,
    };
    let hdr_snap = literal_snapshot(
        PropertyLiteral::Vector(vec![
            NumericLiteral::Float(4.5),
            NumericLiteral::Float(1.0),
            NumericLiteral::Float(0.8),
        ]),
        None,
    );
    let hdr_row = mount_single_row(
        app.world_mut(),
        hdr_root,
        1,
        UniversalRowSpec::new(test_address("lightColor"), hdr_schema, hdr_snap),
        test_schema_catalog(),
    );
    let hdr_slot = app
        .world()
        .get::<UniversalRowChromeState>(hdr_row)
        .unwrap()
        .value_slot;
    let hdr_cfgs: Vec<&ScalarInputConfig> = collect_descendants(app.world(), hdr_slot)
        .into_iter()
        .filter_map(|e| app.world().get::<ScalarInputConfig>(e))
        .collect();
    assert_eq!(hdr_cfgs.len(), 3);
    assert_eq!(hdr_cfgs[0].effective_soft_max(), Some(1.0));
    assert_eq!(
        hdr_cfgs[0].effective_hard_max(),
        None,
        "HDR linear color scalar must allow unbounded exposure above 1.0"
    );
}

#[test]
fn vec2_size_aspect_lock_spatial_accents_and_exact_64bit_integers() {
    let (mut app, root) = setup_app();

    // 1. `Vec3Position` gets spatial X/Y/Z accents; `Vec2Size` gets neutral W/H + aspect lock button.
    let mut pos3 = PropertySchema::new("pos", ValueDomain::VecN {
        dim: 3,
        scalar: ScalarKind::Float,
    });
    pos3.subtype = PropertySubType::Vec3Position;
    let pos_row = mount_single_row(
        app.world_mut(),
        root,
        1,
        UniversalRowSpec::new(
            test_address("pos"),
            pos3,
            literal_snapshot(
                PropertyLiteral::Vector(vec![
                    NumericLiteral::Float(1.0),
                    NumericLiteral::Float(2.0),
                    NumericLiteral::Float(3.0),
                ]),
                None,
            ),
        ),
        test_schema_catalog(),
    );
    {
        let w = app.world();
        let slot = w.get::<UniversalRowChromeState>(pos_row).unwrap().value_slot;
        let accents: Vec<Option<Color>> = collect_descendants(w, slot)
            .into_iter()
            .filter_map(|e| w.get::<ScalarInputConfig>(e).map(|c| c.prefix_accent))
            .collect();
        assert_eq!(
            accents,
            vec![
                Some(ScalarPrefixAccent::X.color()),
                Some(ScalarPrefixAccent::Y.color()),
                Some(ScalarPrefixAccent::Z.color()),
            ]
        );
    }

    let mut canvas = PropertySchema::new("canvasSize", ValueDomain::VecN {
        dim: 2,
        scalar: ScalarKind::Int,
    });
    canvas.subtype = PropertySubType::Vec2Size;
    let canvas_row = mount_single_row(
        app.world_mut(),
        root,
        2,
        UniversalRowSpec::new(
            test_address("canvasSize"),
            canvas,
            literal_snapshot(
                PropertyLiteral::Vector(vec![
                    NumericLiteral::Int(1920),
                    NumericLiteral::Int(1080),
                ]),
                None,
            ),
        ),
        test_schema_catalog(),
    );
    let (w_scalar, lock_btn) = {
        let w = app.world();
        let slot = w
            .get::<UniversalRowChromeState>(canvas_row)
            .unwrap()
            .value_slot;
        let desc = collect_descendants(w, slot);
        let scalars: Vec<Entity> = desc
            .iter()
            .copied()
            .filter(|&e| w.get::<PetalsScalarParts>(e).is_some())
            .collect();
        let lock = desc
            .iter()
            .copied()
            .find(|&e| w.get::<Vec2AspectLockToggle>(e).is_some())
            .expect("mounted Vec2AspectLockToggle");
        (scalars[0], lock)
    };

    // Enable aspect lock (`1920:1080` = `16:9`), then change `W` to `2560` -> `H` scales to `1440`!
    app.world_mut().trigger(Activate { entity: lock_btn });
    app.world_mut().flush();
    assert!(
        app.world()
            .get::<Vec2AspectLockState>(lock_btn)
            .unwrap()
            .locked
    );

    app.world_mut().trigger(ScalarValueChange {
        entity: w_scalar,
        value: 2560.0,
        formatted: "2560".into(),
        committed: true,
    });
    app.world_mut().flush();

    {
        let last = app.world().resource::<RecordedEdits>().0.last().unwrap();
        let UniversalPropertyAction::Write(LeafWrite::SetChannels(ref edit)) = last.action else {
            panic!("expected SetChannels, got {:?}", last.action);
        };
        assert_eq!(edit.changed_mask, ChannelMask::CH0 | ChannelMask::CH1);
        assert_eq!(
            edit.values,
            vec![NumericLiteral::Int(2560), NumericLiteral::Int(1440)]
        );
    }

    // 2. Exact 64-bit integer (`9007199254740993`, > 2^53) round-trips without `f64` precision loss!
    let large_int: i64 = 9_007_199_254_740_993;
    let int_row = mount_single_row(
        app.world_mut(),
        root,
        3,
        UniversalRowSpec::new(
            test_address("seed64"),
            PropertySchema::new("seed64", ValueDomain::Int),
            literal_snapshot(PropertyLiteral::int(large_int), Some("9007199254740993")),
        ),
        test_schema_catalog(),
    );
    let int_parts = {
        let w = app.world();
        let slot = w.get::<UniversalRowChromeState>(int_row).unwrap().value_slot;
        collect_descendants(w, slot)
            .into_iter()
            .find_map(|e| w.get::<PetalsScalarParts>(e).copied())
            .unwrap()
    };
    assert_eq!(
        app.world()
            .get::<EditableText>(int_parts.text_input)
            .unwrap()
            .value()
            .to_string(),
        "9007199254740993"
    );
    app.world_mut().trigger(ScalarValueChange {
        entity: int_parts.root,
        value: large_int as f64,
        formatted: "9007199254740993".into(),
        committed: true,
    });
    app.world_mut().flush();
    assert_eq!(
        app.world().resource::<RecordedEdits>().0.last().unwrap().action,
        UniversalPropertyAction::Write(LeafWrite::SetLiteral(PropertyLiteral::int(large_int)))
    );
}

#[test]
fn reconciliation_preserves_focused_text_and_mid_scrub_scalar_while_updating_tokens() {
    let (mut app, root) = setup_app();
    let schemas = test_schema_catalog();

    let addr_title = test_address("title");
    let addr_scale = test_address("scale");

    let make_form = |gen_num: u64, title_val: &str, scale_val: f64| UniversalFormSpec {
        form_generation: gen_num,
        sections: vec![UniversalSectionSpec::flat(
            "main",
            vec![
                UniversalRowSpec::new(
                    addr_title.clone(),
                    PropertySchema::new("title", ValueDomain::String),
                    literal_snapshot(PropertyLiteral::string(title_val), None),
                )
                .with_token(InteractionToken {
                    session_id: SessionId::new(1),
                    form_generation: gen_num,
                    interaction_id: gen_num * 10 + 1,
                }),
                UniversalRowSpec::new(
                    addr_scale.clone(),
                    {
                        let mut s = PropertySchema::new("scale", ValueDomain::Float);
                        s.numeric = Some(NumericPolicy::authoring_only(NumericRange {
                            soft_min: Some(0.0),
                            soft_max: Some(5.0),
                            hard_min: Some(0.0),
                            hard_max: Some(10.0),
                            step: 0.25,
                            precision: Some(2),
                            unit: PropertyUnit::None,
                        }));
                        s
                    },
                    literal_snapshot(PropertyLiteral::float(scale_val), None),
                )
                .with_token(InteractionToken {
                    session_id: SessionId::new(1),
                    form_generation: gen_num,
                    interaction_id: gen_num * 10 + 2,
                }),
            ],
        )],
        schemas: schemas.clone(),
    };

    mount_or_reconcile_universal_form(app.world_mut(), root, make_form(1, "initial", 1.0));
    app.world_mut().flush();

    let (title_input, scale_parts) = {
        let w = app.world();
        let st = w.get::<UniversalFormState>(root).unwrap();
        let title_slot = w
            .get::<UniversalRowChromeState>(st.rows[&addr_title])
            .unwrap()
            .value_slot;
        let t_in = collect_descendants(w, title_slot)
            .into_iter()
            .find(|&e| w.get::<EditableText>(e).is_some())
            .unwrap();
        let scale_slot = w
            .get::<UniversalRowChromeState>(st.rows[&addr_scale])
            .unwrap()
            .value_slot;
        let s_parts = collect_descendants(w, scale_slot)
            .into_iter()
            .find_map(|e| w.get::<PetalsScalarParts>(e).copied())
            .unwrap();
        (t_in, s_parts)
    };

    // 1. Focus `title_input` and type live draft `"編集中"`, then reconcile with stale `"external"`:
    //    `title_input` entity & draft `"編集中"` stay untouched, while its `InteractionToken`
    //    stamps `form_generation = 2` and unfocused `scale` updates to `2.5`!
    {
        let w = app.world_mut();
        w.resource_mut::<InputFocus>()
            .set(title_input, FocusCause::Navigated);
        w.get_mut::<EditableText>(title_input)
            .unwrap()
            .editor_mut()
            .set_text("編集中");
    }

    mount_or_reconcile_universal_form(app.world_mut(), root, make_form(2, "external", 2.5));
    app.world_mut().flush();

    {
        let w = app.world();
        assert_eq!(
            w.get::<EditableText>(title_input).unwrap().value().to_string(),
            "編集中"
        );
        assert_eq!(
            w.get::<UniversalControlBinding>(title_input)
                .unwrap()
                .token
                .form_generation,
            2,
            "active row binding must receive refreshed form_generation token"
        );
        assert_eq!(
            w.get::<EditableText>(scale_parts.text_input)
                .unwrap()
                .value()
                .to_string(),
            "2.5"
        );
        assert!(w.get::<PendingUniversalReconcile>(root).is_some());
    }

    // Clear text focus and start a horizontal drag scrub on `scale_parts`, then reconcile mid-scrub:
    {
        let w = app.world_mut();
        w.resource_mut::<InputFocus>().clear();
        let loc = |pos: Vec2| Location {
            target: NormalizedRenderTarget::None {
                width: 1280,
                height: 720,
            },
            position: pos,
        };
        let start = Vec2::new(80.0, 80.0);
        w.trigger(PointerPress {
            entity: scale_parts.scrubber,
            pointer: Pointer::new(PointerId::Mouse, loc(start)),
            button: PointerButton::Primary,
            hit: HitData::new(scale_parts.scrubber, 0.0, None, None),
            count: 1,
        });
        w.flush();
        w.trigger(PointerDragStart {
            entity: scale_parts.scrubber,
            pointer: Pointer::new(PointerId::Mouse, loc(start)),
            button: PointerButton::Primary,
            hit: HitData::new(scale_parts.scrubber, 0.0, None, None),
        });
        w.flush();
        w.trigger(PointerDrag {
            entity: scale_parts.scrubber,
            pointer: Pointer::new(PointerId::Mouse, loc(start + Vec2::new(7.0, 0.0))),
            button: PointerButton::Primary,
            delta: Vec2::new(7.0, 0.0),
            distance: Vec2::new(7.0, 0.0),
        });
        w.flush();
        assert!(is_scalar_input_active(w, scale_parts.root));
    }

    let scrubbed_text = app
        .world()
        .get::<EditableText>(scale_parts.text_input)
        .unwrap()
        .value()
        .to_string();

    mount_or_reconcile_universal_form(app.world_mut(), root, make_form(3, "committed_title", 1.0));
    app.world_mut().flush();

    {
        let w = app.world();
        assert_eq!(
            w.get::<EditableText>(title_input).unwrap().value().to_string(),
            "committed_title",
            "now-unfocused title input updates cleanly"
        );
        assert_eq!(
            w.get::<ScalarDragState>(scale_parts.root).unwrap().mode,
            ScalarEditMode::Scrubbing,
            "mid-scrub scalar input MUST not be reset by reconciliation"
        );
        assert_eq!(
            w.get::<EditableText>(scale_parts.text_input)
                .unwrap()
                .value()
                .to_string(),
            scrubbed_text
        );
    }
}

#[test]
fn layer4_invocation_inspector_ordered_list_pose_stability_struct_inspector_and_statement_frame() {
    let (mut app, root) = setup_app();
    let schemas = test_schema_catalog();

    // ------------------------------------------------------------------------
    // 1. Layer 4B `InvocationInspector`: adding a 2nd `.pose(...)` mutates ZERO
    //    section/row entities (`UniversalOrderedListWidget` updates 1 -> 2 in-place),
    //    exposes searchable `+ Add Property` menu, and wires `Await` toggle.
    // ------------------------------------------------------------------------
    let char_callable = CallableKey::global(ScriptDomain::Story, "char");
    let base_addr = PropertyAddress::new(
        DocumentId::new("scripts/ch01.hks"),
        TargetId::hks_invocation(char_callable.clone(), 0..64),
        PropertyPath::root(),
    );

    let name_prop = {
        let mut p = PropertySchema::new("name", ValueDomain::String);
        p.meta.label = "Character".into();
        p.subtype = PropertySubType::CatalogSymbol(CatalogDomain::CharacterId);
        p
    };
    let pose_item_prop = {
        let mut p = PropertySchema::new("value", ValueDomain::String);
        p.meta.label = "Pose".into();
        p
    };
    let char_invocation = InvocationSchema {
        callable: char_callable,
        display_name: "Character".into(),
        category: Some("Story".into()),
        icon: None,
        doc: Some("Spawns or updates a stage character actor.".into()),
        role: CallableRole::Ordinary,
        is_awaitable: true,
        is_statement_commit: true,
        preview: hiraku_schema::PreviewCapability::LiveOverride,
        overloads: vec![InvocationVariantSchema {
            signature: SignatureKey::new("char(String)->ActorBuilder"),
            params: vec![ParamDecl {
                id: ParamId::new(0),
                names: ParamNames::from_external("name", "Character"),
                type_name: "String".into(),
                domain: ValueDomain::String,
                omission: ParameterOmission::Required,
                expression_modes: vec![ExpressionMode::Immediate],
                is_trailing_callable: false,
            }],
            projections: vec![ProjectedProperty::new(
                ArgProjection::single(ParamId::new(0)),
                name_prop.clone(),
            )],
            return_type: "ActorBuilder".into(),
            doc: None,
        }],
        fluent_modifiers: (0..9)
            .map(|i| FluentModifierSchema {
                method_name: if i == 0 {
                    "pose".into()
                } else {
                    format!("mod{i}")
                },
                receiver_type: "ActorBuilder".into(),
                return_type: "ActorBuilder".into(),
                label: if i == 0 {
                    "Poses".into()
                } else {
                    format!("Modifier {i}")
                },
                group: Some("Character".into()),
                doc: None,
                pinned: i == 0,
                cardinality: if i == 0 {
                    FluentCardinality::OrderedList
                } else {
                    FluentCardinality::Singleton
                },
                order: i,
                is_terminal: false,
                is_statement_commit: false,
                preview: hiraku_schema::PreviewCapability::LiveOverride,
                visible_when: None,
                enabled_when: None,
                active_when: None,
                overloads: vec![InvocationVariantSchema {
                    signature: SignatureKey::new(format!("m{i}")),
                    params: vec![ParamDecl {
                        id: ParamId::new(0),
                        names: ParamNames::from_external("value", "Value"),
                        type_name: "String".into(),
                        domain: ValueDomain::String,
                        omission: ParameterOmission::Required,
                        expression_modes: vec![ExpressionMode::Immediate],
                        is_trailing_callable: false,
                    }],
                    projections: vec![ProjectedProperty::new(
                        ArgProjection::single(ParamId::new(0)),
                        pose_item_prop.clone(),
                    )],
                    return_type: "ActorBuilder".into(),
                    doc: None,
                }],
            })
            .collect(),
    };

    let make_pose_list_spec = |gen_num: u64, poses: &[(&str, u64)]| -> InvocationInspectorSpec {
        let mut list_schema = PropertySchema::new(
            "pose",
            ValueDomain::List {
                item: Box::new(pose_item_prop.clone()),
                min_len: None,
                max_len: None,
            },
        );
        list_schema.meta.label = "Poses".into();
        let pose_addr = base_addr.with_path(PropertyPath::modifier("pose"));
        let mut pose_row = UniversalRowSpec::new(
            pose_addr,
            list_schema,
            literal_snapshot(PropertyLiteral::List(Vec::new()), None),
        );
        pose_row.ordered_list_items = poses
            .iter()
            .enumerate()
            .map(|(occ, (p_name, sid))| OrderedListItemSnapshot {
                occurrence: occ,
                item_id: StableItemId::new(*sid),
                address: base_addr.with_path(PropertyPath::new(vec![
                    PathSegment::ModifierOccurrence {
                        method: "pose".into(),
                        occurrence: occ,
                        stable_id: Some(StableItemId::new(*sid)),
                    },
                ])),
                snapshot: literal_snapshot(PropertyLiteral::string(*p_name), None),
            })
            .collect();

        InvocationInspectorSpec {
            target_address: base_addr.clone(),
            invocation: char_invocation.clone(),
            active_signature: SignatureKey::new("char(String)->ActorBuilder"),
            form: UniversalFormSpec {
                form_generation: gen_num,
                sections: vec![
                    UniversalSectionSpec::collapsible(
                        "root_parameters",
                        "Parameters",
                        true,
                        vec![UniversalRowSpec::new(
                            base_addr.with_path(PropertyPath::root_prop("name")),
                            name_prop.clone(),
                            literal_snapshot(PropertyLiteral::string("akari"), None),
                        )],
                    ),
                    UniversalSectionSpec::collapsible(
                        "fluent_character",
                        "Character",
                        true,
                        vec![pose_row],
                    ),
                ],
                schemas: schemas.clone(),
            },
            addable_modifiers: (0..9)
                .map(|i| super::invocation::AddableModifierOption {
                    method_name: if i == 0 {
                        "pose".into()
                    } else {
                        format!("mod{i}")
                    },
                    label: if i == 0 {
                        "Poses".into()
                    } else {
                        format!("Modifier {i}")
                    },
                    group: "Character".into(),
                    doc: None,
                    repeatable: i == 0,
                })
                .collect(),
            execution: ExecutionContractSpec {
                show_await_toggle: true,
                awaited: false,
                result_binding: Some("actorTask".into()),
                anchor: None,
            },
            token: InteractionToken::default(),
        }
    };

    mount_or_reconcile_invocation_inspector(
        app.world_mut(),
        root,
        make_pose_list_spec(1, &[("smile", 101)]),
    );
    app.world_mut().flush();

    let (pose_row_before, section_count_before) = {
        let w = app.world();
        let desc = collect_descendants(w, root);
        let form_ent = desc
            .iter()
            .copied()
            .find(|&e| w.get::<UniversalFormState>(e).is_some())
            .unwrap();
        let fs = w.get::<UniversalFormState>(form_ent).unwrap();
        let pose_row = fs.rows[&base_addr.with_path(PropertyPath::modifier("pose"))];
        let list_widget = desc
            .iter()
            .find_map(|&e| w.get::<UniversalOrderedListWidget>(e))
            .unwrap();
        assert_eq!(list_widget.item_count, 1);
        (pose_row, fs.sections.len())
    };

    // Add a 2nd `.pose("wink")`: same `FormRow` entity & same section count (zero layout mutation!).
    mount_or_reconcile_invocation_inspector(
        app.world_mut(),
        root,
        make_pose_list_spec(2, &[("smile", 101), ("wink", 102)]),
    );
    app.world_mut().flush();

    let (add_btn, await_sw) = {
        let w = app.world();
        let desc = collect_descendants(w, root);
        let form_ent = desc
            .iter()
            .copied()
            .find(|&e| w.get::<UniversalFormState>(e).is_some())
            .unwrap();
        let fs = w.get::<UniversalFormState>(form_ent).unwrap();
        assert_eq!(
            fs.rows[&base_addr.with_path(PropertyPath::modifier("pose"))],
            pose_row_before,
            "adding a 2nd .pose(...) MUST preserve the exact same FormRow entity without panel mutation"
        );
        assert_eq!(fs.sections.len(), section_count_before);
        let list_widget = desc
            .iter()
            .find_map(|&e| w.get::<UniversalOrderedListWidget>(e))
            .unwrap();
        assert_eq!(list_widget.item_count, 2);
        let item_ids: Vec<Option<StableItemId>> = desc
            .iter()
            .filter_map(|&e| w.get::<UniversalOrderedListItemRow>(e).map(|r| r.stable_item_id))
            .collect();
        assert_eq!(
            item_ids,
            vec![
                Some(StableItemId::new(101)),
                Some(StableItemId::new(102))
            ]
        );

        let add = desc
            .iter()
            .copied()
            .find(|&e| w.get::<UniversalAddPropertyButton>(e).is_some())
            .unwrap();
        let aw = desc
            .iter()
            .copied()
            .find(|&e| w.get::<UniversalAwaitToggle>(e).is_some())
            .unwrap();
        (add, aw)
    };

    // Click `+ Add Property` -> searchable dropdown (`9 >= 8`), select `mod3`, and toggle `Await`.
    app.world_mut().trigger(Activate { entity: add_btn });
    app.world_mut().flush();
    let add_dropdown = *app
        .world_mut()
        .query::<&Dropdown>()
        .single(app.world())
        .unwrap();
    assert!(add_dropdown.filter.is_some());
    app.world_mut().trigger(hiraku_petals::DropdownSelected {
        entity: add_dropdown.root,
        option_id: "mod3".into(),
    });
    app.world_mut().trigger(Activate { entity: await_sw });
    app.world_mut().flush();

    assert_eq!(
        app.world().resource::<RecordedAddModifiers>().0[0].method_name,
        "mod3"
    );
    assert!(app.world().resource::<RecordedAwaits>().0[0].awaited);

    // ------------------------------------------------------------------------
    // 2. Layer 4B `StructInspector`: categorized collapsible sections (`General`, `Rendering`).
    // ------------------------------------------------------------------------
    let (_, struct_root) = setup_app();
    let settings_schema = StructSchema {
        id: StructSchemaRef::new("ProjectSettings"),
        public_name: "Project Settings".into(),
        domain: ScriptDomain::Data,
        module: None,
        doc: Some("settings.hson".into()),
        semantics: RecordSemantics::Complete,
        empty_container_policy: EmptyContainerPolicy::Preserve,
        fields: vec![
            StructFieldSchema {
                name: "blendSpace".into(),
                property: {
                    let mut p = PropertySchema::new(
                        "blendSpace",
                        ValueDomain::Enum(EnumSchemaRef::new("BlendSpace")),
                    );
                    p.meta.section = Some("General".into());
                    p
                },
                required: false,
                default_const: Some(PropertyLiteral::unit_enum("linear")),
            },
            StructFieldSchema {
                name: "tonemapping".into(),
                property: {
                    let mut p = PropertySchema::new("tonemapping", ValueDomain::String);
                    p.meta.section = Some("Rendering".into());
                    p
                },
                required: false,
                default_const: Some(PropertyLiteral::string("tonyMcMapface")),
            },
        ],
    };
    let hson_root_addr = PropertyAddress::new(
        DocumentId::new("settings.hson"),
        TargetId::hson_root("ProjectSettings"),
        PropertyPath::root(),
    );
    let tone_addr = hson_root_addr.child(PathSegment::Field("tonemapping".into()));
    let struct_spec = StructInspectorSpec {
        root_address: hson_root_addr.clone(),
        struct_schema: settings_schema,
        show_header: true,
        form: UniversalFormSpec {
            form_generation: 1,
            sections: vec![
                UniversalSectionSpec::collapsible(
                    "general",
                    "General",
                    true,
                    vec![UniversalRowSpec::new(
                        hson_root_addr.child(PathSegment::Field("blendSpace".into())),
                        PropertySchema::new(
                            "blendSpace",
                            ValueDomain::Enum(EnumSchemaRef::new("BlendSpace")),
                        ),
                        literal_snapshot(PropertyLiteral::unit_enum("srgb"), Some(".srgb")),
                    )],
                ),
                UniversalSectionSpec::collapsible(
                    "rendering",
                    "Rendering",
                    true,
                    vec![UniversalRowSpec::new(
                        tone_addr.clone(),
                        PropertySchema::new("tonemapping", ValueDomain::String),
                        literal_snapshot(PropertyLiteral::string("tonyMcMapface"), None),
                    )
                    .with_conditions(RowConditionState {
                        visible: TruthValue::True,
                        enabled: TruthValue::True,
                        active: TruthValue::False,
                    })],
                ),
            ],
            schemas: schemas.clone(),
        },
    };
    mount_or_reconcile_struct_inspector(app.world_mut(), struct_root, struct_spec);
    app.world_mut().flush();
    {
        let w = app.world();
        let desc = collect_descendants(w, struct_root);
        let collapsible_count = desc
            .iter()
            .filter(|&&e| w.get::<CollapsibleSection>(e).is_some())
            .count();
        assert_eq!(collapsible_count, 2);
        let form_ent = desc
            .iter()
            .copied()
            .find(|&e| w.get::<UniversalFormState>(e).is_some())
            .unwrap();
        let tone_row = w.get::<UniversalFormState>(form_ent).unwrap().rows[&tone_addr];
        assert!(w.get::<FormRowState>(tone_row).unwrap().inactive_dimmed);
        assert!(
            desc.iter()
                .any(|&e| matches!(w.get::<SegmentChip>(e), Some(c) if c.id == "srgb" && c.selected)),
            "BlendSpace unit enum <= 4 variants must render segmented chips with .srgb selected"
        );
    }

    // ------------------------------------------------------------------------
    // 3. Layer 4A `StatementFrame`: `Dialogue` mode switch & `BlockWrapper` (`CallableRole::TrailingBody`).
    // ------------------------------------------------------------------------
    let (mut frame_app, frame_root) = setup_app();
    let dialogue_spec = StatementFrameSpec {
        form_generation: 1,
        schemas: schemas.clone(),
        kind: StatementFrameKind::Dialogue {
            mode: StatementDialogueMode::ColonSyntax,
            speaker_slot: Some(StatementSlotSpec::new(UniversalRowSpec::new(
                test_address("speaker"),
                PropertySchema::new("speaker", ValueDomain::String),
                literal_snapshot(PropertyLiteral::string("akari"), None),
            ))),
            text_slot: StatementSlotSpec::new(UniversalRowSpec::new(
                test_address("line"),
                {
                    let mut p = PropertySchema::new("line", ValueDomain::String);
                    p.subtype = PropertySubType::MarkupText;
                    p
                },
                literal_snapshot(PropertyLiteral::string("请稍等一下……"), None),
            )),
        },
    };
    mount_or_reconcile_statement_frame(frame_app.world_mut(), frame_root, dialogue_spec);
    frame_app.world_mut().flush();

    let say_chip = {
        let w = frame_app.world();
        let desc = collect_descendants(w, frame_root);
        let hdr = desc
            .iter()
            .find_map(|&e| w.get::<UniversalStatementHeader>(e))
            .unwrap();
        assert_eq!(hdr.construct_tag, "dialogue");
        desc.iter()
            .copied()
            .find(|&e| matches!(w.get::<SegmentChip>(e), Some(c) if c.id == "say"))
            .unwrap()
    };
    frame_app.world_mut().trigger(Activate { entity: say_chip });
    frame_app.world_mut().flush();
    assert_eq!(
        frame_app.world().resource::<RecordedStatementActions>().0[0].action,
        UniversalStatementAction::SwitchDialogueMode {
            colon_syntax: false
        }
    );

    // Also verify `StatementFrameSpec::invocation_is_block_wrapper` detects `CallableRole::TrailingBody`!
    let mut with_input_inv = char_invocation;
    with_input_inv.callable =
        CallableKey::namespaced(ScriptDomain::Story, "story", "withInput");
    with_input_inv.display_name = "With Input".into();
    with_input_inv.role = CallableRole::TrailingBody;
    assert!(StatementFrameSpec::invocation_is_block_wrapper(
        &with_input_inv,
        None
    ));
    let _ = Checked;
}

#[test]
fn duration_raw_display_text_payload_enum_variant_draft_cache_and_mixed_placeholder() {
    let (mut app, root) = setup_app();
    let schemas = test_schema_catalog();

    // 1. `DurationSec` preserves verbatim `"300ms"` and `"0.5s"` `raw_display_text` without reformatting!
    let mut dur_schema = PropertySchema::new("time", ValueDomain::Float);
    dur_schema.subtype = PropertySubType::DurationSec {
        literal_syntax: DurationSyntax::HksSuffixed,
    };
    for (ms_val, verbatim) in [(300.0, "300ms"), (500.0, "0.5s")] {
        let row_ent = mount_single_row(
            app.world_mut(),
            root,
            1,
            UniversalRowSpec::new(
                test_address("time"),
                dur_schema.clone(),
                literal_snapshot(PropertyLiteral::duration_ms(ms_val), Some(verbatim)),
            ),
            schemas.clone(),
        );
        let slot = app
            .world()
            .get::<UniversalRowChromeState>(row_ent)
            .unwrap()
            .value_slot;
        let parts = collect_descendants(app.world(), slot)
            .into_iter()
            .find_map(|e| app.world().get::<PetalsScalarParts>(e).copied())
            .unwrap();
        assert_eq!(
            app.world()
                .get::<EditableText>(parts.text_input)
                .unwrap()
                .value()
                .to_string(),
            verbatim
        );
    }

    // 2. Payload `Enum` (`UiOffset`: `.abs(120, 340)` vs cached `.rel(50, 75)`) restores cached
    //    inactive variant payload on variant switch!
    let offset_schema =
        PropertySchema::new("offset", ValueDomain::Enum(EnumSchemaRef::new("UiOffset")));
    let offset_snap = literal_snapshot(
        PropertyLiteral::Enum {
            type_name: Some("UiOffset".into()),
            variant: "abs".into(),
            payload: vec![PropertyLiteral::float(120.0), PropertyLiteral::float(340.0)],
        },
        None,
    );
    let mut offset_spec = UniversalRowSpec::new(test_address("offset"), offset_schema, offset_snap);
    offset_spec.cached_variant_payloads.insert(
        "rel".into(),
        vec![PropertyLiteral::float(50.0), PropertyLiteral::float(75.0)],
    );
    let offset_row = mount_single_row(app.world_mut(), root, 2, offset_spec, schemas.clone());
    let rel_chip = {
        let w = app.world();
        let slot = w
            .get::<UniversalRowChromeState>(offset_row)
            .unwrap()
            .value_slot;
        let desc = collect_descendants(w, slot);
        assert_eq!(
            desc.iter()
                .find_map(|&e| w.get::<UniversalVariantSelector>(e))
                .unwrap()
                .active_variant,
            "abs"
        );
        desc.iter()
            .copied()
            .find(|&e| matches!(w.get::<SegmentChip>(e), Some(c) if c.id == "rel"))
            .expect("mounted .rel variant chip")
    };
    app.world_mut().trigger(Activate { entity: rel_chip });
    app.world_mut().flush();
    assert_eq!(
        app.world().resource::<RecordedEdits>().0.last().unwrap().action,
        UniversalPropertyAction::Write(LeafWrite::SelectVariant {
            variant: "rel".into(),
            payload: vec![PropertyLiteral::float(50.0), PropertyLiteral::float(75.0)],
        })
    );

    // 3. Multi-select `ReadValue::Mixed` displays `UniversalMixedBadge` (`"—"`).
    let mut mixed_snap = literal_snapshot(PropertyLiteral::string("ignored"), None);
    mixed_snap.value = ReadValue::Mixed;
    mixed_snap.presence = Presence::Mixed;
    let mixed_row = mount_single_row(
        app.world_mut(),
        root,
        3,
        UniversalRowSpec::new(
            test_address("mixedProp"),
            PropertySchema::new("mixedProp", ValueDomain::String),
            mixed_snap,
        ),
        schemas,
    );
    assert!(
        app.world()
            .get::<UniversalRowChromeState>(mixed_row)
            .unwrap()
            .mixed_badge
            .is_some()
    );
}

#[test]
fn end_to_end_session_to_struct_inspector_and_block_wrapper_statement_frame_roundtrip() {
    use crate::model::project::{EditorProject, HsonDocument, ScriptDocument};
    use crate::model::universal_inspector::PropertySession;

    let mut bundle = PluginSchemaBundle::new("test.e2e", "1.0.0");
    bundle.enums.insert(
        EnumSchemaRef::new("Data.BlendSpace"),
        EnumSchema {
            id: EnumSchemaRef::new("Data.BlendSpace"),
            public_name: "BlendSpace".into(),
            domain: ScriptDomain::Data,
            module: None,
            doc: None,
            variants: vec![
                EnumVariantSchema::unit("linear", "Linear"),
                EnumVariantSchema::unit("srgb", "sRGB"),
            ],
        },
    );

    let mut tonemapping_prop = PropertySchema::new("tonemapping", ValueDomain::String);
    tonemapping_prop.meta.active_when =
        Some(ConditionExpr::Eq("../hdr".into(), PropertyLiteral::bool(true)));

    bundle.structs.insert(
        StructSchemaRef::new("Data.RenderingSettings"),
        StructSchema {
            id: StructSchemaRef::new("Data.RenderingSettings"),
            public_name: "RenderingSettings".into(),
            domain: ScriptDomain::Data,
            module: None,
            doc: None,
            semantics: RecordSemantics::Complete,
            empty_container_policy: EmptyContainerPolicy::PruneIfEquivalentToAbsent,
            fields: vec![
                StructFieldSchema {
                    name: "hdr".into(),
                    property: PropertySchema::new("hdr", ValueDomain::Bool),
                    required: false,
                    default_const: Some(PropertyLiteral::bool(false)),
                },
                StructFieldSchema {
                    name: "tonemapping".into(),
                    property: tonemapping_prop,
                    required: false,
                    default_const: Some(PropertyLiteral::string("none")),
                },
            ],
        },
    );

    let mut canvas_prop = PropertySchema::new(
        "canvasSize",
        ValueDomain::VecN {
            dim: 2,
            scalar: ScalarKind::Int,
        },
    );
    canvas_prop.subtype = PropertySubType::Vec2Size;

    let settings_struct = StructSchema {
        id: StructSchemaRef::new("Data.ProjectSettings"),
        public_name: "ProjectSettings".into(),
        domain: ScriptDomain::Data,
        module: None,
        doc: None,
        semantics: RecordSemantics::Complete,
        empty_container_policy: EmptyContainerPolicy::Preserve,
        fields: vec![
            StructFieldSchema {
                name: "canvasSize".into(),
                property: canvas_prop,
                required: false,
                default_const: Some(PropertyLiteral::Vector(vec![
                    NumericLiteral::Int(1920),
                    NumericLiteral::Int(1080),
                ])),
            },
            StructFieldSchema {
                name: "blendSpace".into(),
                property: PropertySchema::new(
                    "blendSpace",
                    ValueDomain::Enum(EnumSchemaRef::new("Data.BlendSpace")),
                ),
                required: false,
                default_const: Some(PropertyLiteral::unit_enum("linear")),
            },
            StructFieldSchema {
                name: "rendering".into(),
                property: PropertySchema::new(
                    "rendering",
                    ValueDomain::Struct(StructSchemaRef::new("Data.RenderingSettings")),
                ),
                required: false,
                default_const: None,
            },
        ],
    };
    bundle.structs.insert(
        StructSchemaRef::new("Data.ProjectSettings"),
        settings_struct.clone(),
    );

    // `story.withInput(patch) { ... }` (`RecordExpand` + `CallableRole::TrailingBody`)
    bundle.structs.insert(
        StructSchemaRef::new("Story.InputPermissions"),
        StructSchema {
            id: StructSchemaRef::new("Story.InputPermissions"),
            public_name: "InputPermissions".into(),
            domain: ScriptDomain::Story,
            module: None,
            doc: None,
            semantics: RecordSemantics::ReplaceWithDefaults,
            empty_container_policy: EmptyContainerPolicy::Preserve,
            fields: vec![StructFieldSchema {
                name: "advance".into(),
                property: PropertySchema::new("advance", ValueDomain::Bool),
                required: false,
                default_const: Some(PropertyLiteral::bool(true)),
            }],
        },
    );
    let mut enabled_prop = PropertySchema::new("enabled", ValueDomain::Bool);
    enabled_prop.meta.allow_driver = true;
    bundle.structs.insert(
        StructSchemaRef::new("Story.InputPatch"),
        StructSchema {
            id: StructSchemaRef::new("Story.InputPatch"),
            public_name: "InputPatch".into(),
            domain: ScriptDomain::Story,
            module: None,
            doc: None,
            semantics: RecordSemantics::SparseMerge,
            empty_container_policy: EmptyContainerPolicy::Preserve,
            fields: vec![
                StructFieldSchema {
                    name: "enabled".into(),
                    property: enabled_prop,
                    required: false,
                    default_const: None,
                },
                StructFieldSchema {
                    name: "permissions".into(),
                    property: PropertySchema::new(
                        "permissions",
                        ValueDomain::Struct(StructSchemaRef::new("Story.InputPermissions")),
                    ),
                    required: false,
                    default_const: None,
                },
            ],
        },
    );

    let with_input_key = CallableKey::namespaced(ScriptDomain::Story, "story", "withInput");
    let with_input_inv = InvocationSchema {
        callable: with_input_key.clone(),
        display_name: "With Input".into(),
        category: Some("Story".into()),
        icon: None,
        doc: None,
        role: CallableRole::TrailingBody,
        is_awaitable: false,
        is_statement_commit: true,
        preview: hiraku_schema::PreviewCapability::None,
        overloads: vec![InvocationVariantSchema {
            signature: SignatureKey::new("story.withInput(InputPatch,()->Unit)"),
            params: vec![
                ParamDecl {
                    id: ParamId::new(0),
                    names: ParamNames::from_external("patch", "Patch"),
                    type_name: "InputPatch".into(),
                    domain: ValueDomain::Struct(StructSchemaRef::new("Story.InputPatch")),
                    omission: ParameterOmission::Required,
                    expression_modes: vec![ExpressionMode::Immediate],
                    is_trailing_callable: false,
                },
                ParamDecl {
                    id: ParamId::new(1),
                    names: ParamNames::from_external("body", "Body"),
                    type_name: "() -> Unit".into(),
                    domain: ValueDomain::String,
                    omission: ParameterOmission::Required,
                    expression_modes: Vec::new(),
                    is_trailing_callable: true,
                },
            ],
            projections: vec![ProjectedProperty::new(
                ArgProjection::record_expand(ParamId::new(0), "Story.InputPatch"),
                PropertySchema::new(
                    "patch",
                    ValueDomain::Struct(StructSchemaRef::new("Story.InputPatch")),
                ),
            )],
            return_type: "Unit".into(),
            doc: None,
        }],
        fluent_modifiers: Vec::new(),
    };
    bundle.invocations.push(with_input_inv.clone());
    bundle.validate_self_contained().unwrap();

    let hson_src = ".{\n    // 设计基准分辨率\n    canvasSize: (1920, 1080),\n    blendSpace: .srgb,\n    rendering: .{\n        hdr: false,\n        tonemapping: \"tonyMcMapface\",\n    },\n}\n";
    let hks_src = "story.withInput(.{\n    enabled: !isCutscene,\n    permissions: .{ advance: false }\n}) {\n    akari: \"请稍等一下……\"\n}";

    let mut project = EditorProject::load_embedded_demo();
    project.documents.clear();
    project.hson_documents.clear();
    project.hson_documents.insert(
        "settings.hson".into(),
        HsonDocument::new("settings.hson".into(), hson_src.into(), hson_src.into()),
    );
    project.documents.insert(
        "scripts/ch01.hks".into(),
        ScriptDocument::from_source_lazy("scripts/ch01.hks".into(), hks_src.into(), false),
    );

    let mut session = PropertySession::new().with_schema_bundles(vec![bundle]);

    // 1. Mount `StructInspector` directly from `PropertySession` for `settings.hson`.
    let (mut app, struct_ui_root) = setup_app();
    let settings_addr = PropertyAddress::new(
        DocumentId::new("settings.hson"),
        TargetId::hson_root("Data.ProjectSettings"),
        PropertyPath::root(),
    );
    mount_or_reconcile_struct_inspector_from_session(
        app.world_mut(),
        struct_ui_root,
        &project,
        &mut session,
        settings_addr.clone(),
        &settings_struct,
        true,
    );
    app.world_mut().flush();

    let blend_revert_btn = {
        let w = app.world();
        let desc = collect_descendants(w, struct_ui_root);
        let form_ent = desc
            .iter()
            .copied()
            .find(|&e| w.get::<UniversalFormState>(e).is_some())
            .unwrap();
        let fs = w.get::<UniversalFormState>(form_ent).unwrap();
        let blend_row = fs.rows[&settings_addr.child(PathSegment::Field("blendSpace".into()))];
        assert!(w.get::<FormRowState>(blend_row).unwrap().override_indicator);

        // Nested `rendering.tonemapping` row evaluates `Eq("../hdr", true)` -> `False` -> dimmed `0.55`!
        let rendering_row = fs.rows[&settings_addr.child(PathSegment::Field("rendering".into()))];
        let tone_addr = settings_addr
            .child(PathSegment::Field("rendering".into()))
            .child(PathSegment::Field("tonemapping".into()));
        let tone_row = collect_descendants(w, rendering_row)
            .into_iter()
            .find(|&e| {
                w.get::<UniversalControlBinding>(e)
                    .is_some_and(|b| b.address == tone_addr && w.get::<FormRow>(e).is_some())
            })
            .expect("mounted nested rendering.tonemapping FormRow");
        assert!(
            w.get::<FormRowState>(tone_row).unwrap().inactive_dimmed,
            "nested rendering.tonemapping must dim to 0.55 when sibling hdr == false"
        );

        w.get::<UniversalRowChromeState>(blend_row)
            .unwrap()
            .revert_button
            .expect("blendSpace revert button")
    };

    // Click `Revert` (`↺`) on `blendSpace` and route the emitted event into `PropertySession`!
    app.world_mut().trigger(Activate {
        entity: blend_revert_btn,
    });
    app.world_mut().flush();
    let rev_ev = app.world().resource::<RecordedEdits>().0.last().cloned().unwrap();
    assert_eq!(rev_ev.action, UniversalPropertyAction::RevertToDefault);
    session
        .revert_to_default(
            &mut project,
            &rev_ev.address,
            &rev_ev.schema,
            rev_ev.anchor.as_ref(),
            Some(rev_ev.token),
        )
        .expect("HSON revert_to_default succeeded");
    let updated_hson = &project.hson_document("settings.hson").unwrap().source;
    assert!(!updated_hson.contains("blendSpace"));
    assert!(updated_hson.contains("// 设计基准分辨率"));
    assert!(updated_hson.contains("canvasSize: (1920, 1080)"));

    // 2. Mount `BlockWrapper` `StatementFrame` from `PropertySession` for `story.withInput(...)`.
    let (mut frame_app, frame_ui_root) = setup_app();
    let with_input_addr = PropertyAddress::new(
        DocumentId::new("scripts/ch01.hks"),
        TargetId::hks_invocation(with_input_key, 0..hks_src.len()),
        PropertyPath::root(),
    );
    mount_or_reconcile_statement_frame_from_session(
        frame_app.world_mut(),
        frame_ui_root,
        &project,
        &mut session,
        with_input_addr,
        &with_input_inv,
        None,
        ExecutionContractSpec::default(),
        1,
    );
    frame_app.world_mut().flush();

    {
        let w = frame_app.world();
        let desc = collect_descendants(w, frame_ui_root);
        let hdr = desc
            .iter()
            .find_map(|&e| w.get::<UniversalStatementHeader>(e))
            .unwrap();
        assert_eq!(hdr.construct_tag, "scope{}");
        // `enabled: !isCutscene` renders as a whole-property purple `Driven` input!
        let driven_inputs: Vec<String> = desc
            .iter()
            .filter(|&&e| w.get::<UniversalDrivenInput>(e).is_some())
            .filter_map(|&e| w.get::<EditableText>(e).map(|ed| ed.value().to_string()))
            .collect();
        assert_eq!(driven_inputs, vec!["!isCutscene".to_string()]);
    }
}

#[test]
fn p1_03_tier5_safe_fallback_locks_entire_row_and_suppresses_revert_driver_and_quick_picks() {
    let (mut app, root) = setup_app();
    let schemas = test_schema_catalog();

    // Property asks for an unregistered custom plugin drawer AND advertises full authoring
    // affordances (`ExplicitOverride`, `can_write`, `can_revert`, `allow_driver`, `quick_picks`).
    let mut fallback_schema = PropertySchema::new("pluginCurve", ValueDomain::Float);
    fallback_schema.meta.label = "Plugin Curve".into();
    fallback_schema.meta.custom_drawer = Some("UnregisteredFuturePluginDrawer".into());
    fallback_schema.meta.allow_driver = true;
    fallback_schema.meta.expression_modes = vec![ExpressionMode::Immediate];
    fallback_schema.meta.quick_picks = vec![hiraku_schema::QuickPickSpec {
        label: "Fast".into(),
        value: PropertyLiteral::float(0.15),
        badge: Some("preset".into()),
    }];

    let mut snap = literal_snapshot(PropertyLiteral::float(0.42), Some("0.42"));
    snap.override_state = OverrideState::ExplicitOverride {
        revert: RevertSemantics::WriteDefaultLiteral(PropertyLiteral::float(0.0)),
    };
    snap.capabilities.can_write = true;
    snap.capabilities.can_revert = true;
    snap.capabilities.allow_driver = true;
    snap.anchor = Some(EditAnchor::new(
        1,
        SignatureKey::new("fx.curve(Float)->Unit"),
        Span::new(12, 16),
    ));

    let row_ent = mount_single_row(
        app.world_mut(),
        root,
        1,
        UniversalRowSpec::new(test_address("pluginCurve"), fallback_schema, snap),
        schemas,
    );
    app.world_mut().flush();

    let jump_btn = {
        let w = app.world();
        let chrome = w.get::<UniversalRowChromeState>(row_ent).unwrap();
        assert!(
            matches!(chrome.active_tier, Some(DrawerTier::Tier5SafeFallback { .. })),
            "expected Tier5SafeFallback, got {:?}",
            chrome.active_tier
        );
        assert!(
            !chrome.controls_enabled,
            "Tier5SafeFallback MUST force controls_enabled = false across the entire row"
        );
        assert!(
            chrome.revert_button.is_none(),
            "Tier5SafeFallback MUST suppress Revert button"
        );
        assert!(
            chrome.driver_toggle.is_none(),
            "Tier5SafeFallback MUST suppress fx Driver toggle"
        );
        assert!(
            chrome.driven_container.is_none(),
            "Tier5SafeFallback MUST suppress editable Driven input overlay"
        );
        assert!(
            chrome.quick_picks_entity.is_none(),
            "Tier5SafeFallback MUST suppress Quick-Pick preset chips"
        );

        let desc = collect_descendants(w, row_ent);
        assert!(
            desc.iter().all(|&e| w.get::<FormRowRevertButton>(e).is_none()),
            "zero FormRowRevertButton entities may exist inside a Tier-5 fallback row"
        );
        assert!(
            desc.iter().all(|&e| w.get::<FormRowDriverToggle>(e).is_none()),
            "zero FormRowDriverToggle entities may exist inside a Tier-5 fallback row"
        );
        assert!(
            desc.iter().all(|&e| w.get::<EditableText>(e).is_none()),
            "zero EditableText inputs may exist inside a Tier-5 fallback row"
        );
        assert_eq!(
            desc.iter()
                .filter(|&&e| w.get::<Tier5SafeFallbackWidget>(e).is_some())
                .count(),
            1
        );
        desc.iter()
            .copied()
            .find(|&e| w.get::<Tier5JumpToSourceButton>(e).is_some())
            .expect("Tier5JumpToSourceButton must remain active for Jump to Source")
    };

    app.world_mut().trigger(Activate { entity: jump_btn });
    app.world_mut().flush();
    assert_eq!(app.world().resource::<RecordedJumps>().0.len(), 1);
    assert!(
        app.world().resource::<RecordedEdits>().0.is_empty(),
        "Tier-5 fallback row must emit zero property write/revert/driver mutations"
    );
}

#[test]
fn p1_c_focused_editable_row_transitioning_to_tier5_safe_fallback_tears_down_editor_and_blocks_writes() {
    let (mut app, root) = setup_app();
    let schemas = test_schema_catalog();
    let addr = test_address("dynamicTitle");

    // 1. Mount an ordinary editable `ValueDomain::String` row at `form_generation = 1`, focus its
    //    `EditableText`, and type a live draft.
    let plain_schema = PropertySchema::new("dynamicTitle", ValueDomain::String);
    let form_v1 = UniversalFormSpec {
        form_generation: 1,
        sections: vec![UniversalSectionSpec::flat(
            "main",
            vec![
                UniversalRowSpec::new(
                    addr.clone(),
                    plain_schema,
                    literal_snapshot(PropertyLiteral::string("hello"), None),
                )
                .with_token(InteractionToken {
                    session_id: SessionId::new(1),
                    form_generation: 1,
                    interaction_id: 11,
                }),
            ],
        )],
        schemas: schemas.clone(),
    };
    mount_or_reconcile_universal_form(app.world_mut(), root, form_v1);
    app.world_mut().flush();

    let (row_ent, old_text_input) = {
        let w = app.world();
        let st = w.get::<UniversalFormState>(root).unwrap();
        let r = st.rows[&addr];
        let slot = w.get::<UniversalRowChromeState>(r).unwrap().value_slot;
        let inp = collect_descendants(w, slot)
            .into_iter()
            .find(|&e| w.get::<EditableText>(e).is_some())
            .expect("initial EditableText mounted");
        (r, inp)
    };

    {
        let w = app.world_mut();
        w.resource_mut::<InputFocus>()
            .set(old_text_input, FocusCause::Navigated);
        w.get_mut::<EditableText>(old_text_input)
            .unwrap()
            .editor_mut()
            .set_text("live_focused_draft");
        assert!(is_universal_row_active(w, row_ent));
    }

    // 2. Reconcile the SAME property address while focused into an unregistered custom plugin drawer
    //    (`Tier5SafeFallback`) at `form_generation = 2`!
    let mut tier5_schema = PropertySchema::new("dynamicTitle", ValueDomain::String);
    tier5_schema.meta.custom_drawer = Some("UnregisteredFuturePluginDrawer".into());
    tier5_schema.meta.allow_driver = true;
    let mut tier5_snap = literal_snapshot(PropertyLiteral::string("hello"), Some("\"hello\""));
    tier5_snap.override_state = OverrideState::ExplicitOverride {
        revert: RevertSemantics::WriteDefaultLiteral(PropertyLiteral::string("")),
    };
    tier5_snap.capabilities.can_write = true;
    tier5_snap.capabilities.can_revert = true;
    tier5_snap.capabilities.allow_driver = true;

    let form_v2 = UniversalFormSpec {
        form_generation: 2,
        sections: vec![UniversalSectionSpec::flat(
            "main",
            vec![
                UniversalRowSpec::new(addr.clone(), tier5_schema, tier5_snap).with_token(
                    InteractionToken {
                        session_id: SessionId::new(1),
                        form_generation: 2,
                        interaction_id: 22,
                    },
                ),
            ],
        )],
        schemas,
    };
    mount_or_reconcile_universal_form(app.world_mut(), root, form_v2);
    app.world_mut().flush();

    // 3. The old focused `EditableText` MUST be despawned immediately, `InputFocus` cleared,
    //    NO writable `form_generation = 2` token refreshed onto any editable control, and
    //    read-only `Tier5SafeFallbackWidget` mounted in its place!
    let w = app.world();
    assert!(
        w.get_entity(old_text_input).is_err(),
        "previously focused EditableText MUST be despawned when row transitions to Tier5SafeFallback"
    );
    assert!(
        w.resource::<InputFocus>().get().is_none(),
        "InputFocus on despawned editable control must be cleared"
    );
    assert!(
        w.get::<PendingUniversalReconcile>(root).is_none(),
        "Tier5SafeFallback transition must apply immediately without deferring behind active focus"
    );
    let chrome = w.get::<UniversalRowChromeState>(row_ent).unwrap();
    assert!(matches!(
        chrome.active_tier,
        Some(DrawerTier::Tier5SafeFallback { .. })
    ));
    assert!(!chrome.controls_enabled);
    let desc = collect_descendants(w, row_ent);
    assert!(desc.iter().all(|&e| w.get::<EditableText>(e).is_none()));
    assert_eq!(
        desc.iter()
            .filter(|&&e| w.get::<Tier5SafeFallbackWidget>(e).is_some())
            .count(),
        1
    );
    assert!(w.resource::<RecordedEdits>().0.is_empty());
}

#[test]
fn p1_04_detached_color_and_picker_overlays_are_dismissed_and_rejected_on_tier5_fallback_and_preserve_unrelated_scrub() {
    use crate::model::project::{EditorProject, MAX_DOCUMENT_UNDO_ENTRIES, ScriptDocument};
    use crate::model::universal_inspector::{ChannelEdit, PropertySession};
    use hiraku_petals::{ColorPanelCancelled, DropdownSelected};

    let (mut app, root) = setup_app();
    let schemas = test_schema_catalog();

    // Populate catalog options so the `@:asset(.sfx)` picker opens a real `Dropdown` overlay!
    app.world_mut()
        .resource_mut::<UniversalCatalogResolver>()
        .assets
        .insert(
            AssetKind::Sfx,
            vec![
                CatalogPickerEntry::simple("sfx/click"),
                CatalogPickerEntry::simple("sfx/boom"),
            ],
        );

    // Set up a real `PropertySession` + `EditorProject` with an active live scrub on an UNRELATED
    // property (`otherTint`) at full 80-entry Undo stack capacity!
    let char_key = CallableKey::global(ScriptDomain::Story, "char");
    let mut sess_bundle = PluginSchemaBundle::new("test.p1_04", "1.0.0");
    let mut color_schema = PropertySchema::new("tint", ValueDomain::Color);
    color_schema.subtype = PropertySubType::ColorSrgb {
        alpha: true,
        encoding: ColorEncoding::Byte255,
    };
    sess_bundle.invocations.push(InvocationSchema {
        callable: char_key.clone(),
        display_name: "Character".into(),
        category: None,
        icon: None,
        doc: None,
        role: CallableRole::Ordinary,
        is_awaitable: false,
        is_statement_commit: true,
        preview: hiraku_schema::PreviewCapability::LiveOverride,
        overloads: vec![InvocationVariantSchema {
            signature: SignatureKey::new("char(String)->ActorBuilder"),
            params: vec![ParamDecl {
                id: ParamId::new(0),
                names: ParamNames::from_external("name", "Name"),
                type_name: "String".into(),
                domain: ValueDomain::String,
                omission: ParameterOmission::Required,
                expression_modes: vec![ExpressionMode::Immediate],
                is_trailing_callable: false,
            }],
            projections: vec![ProjectedProperty::new(
                ArgProjection::single(ParamId::new(0)),
                PropertySchema::new("name", ValueDomain::String),
            )],
            return_type: "ActorBuilder".into(),
            doc: None,
        }],
        fluent_modifiers: vec![FluentModifierSchema {
            method_name: "tint".into(),
            receiver_type: "ActorBuilder".into(),
            return_type: "ActorBuilder".into(),
            label: "Tint".into(),
            group: Some("Appearance".into()),
            doc: None,
            pinned: false,
            cardinality: FluentCardinality::Singleton,
            order: 40,
            is_terminal: false,
            is_statement_commit: false,
            preview: hiraku_schema::PreviewCapability::LiveOverride,
            visible_when: None,
            enabled_when: None,
            active_when: None,
            overloads: vec![InvocationVariantSchema {
                signature: SignatureKey::new("ActorBuilder::tint(Int,Int,Int,Int)"),
                params: (0..4)
                    .map(|i| ParamDecl {
                        id: ParamId::new(i),
                        names: ParamNames::from_external(format!("c{i}"), format!("C{i}")),
                        type_name: "Int".into(),
                        domain: ValueDomain::Int,
                        omission: ParameterOmission::Required,
                        expression_modes: vec![ExpressionMode::Immediate],
                        is_trailing_callable: false,
                    })
                    .collect(),
                projections: vec![ProjectedProperty::new(
                    ArgProjection::composite_slice(
                        ParamId::new(0),
                        [("R", 255.0), ("G", 255.0), ("B", 255.0), ("A", 255.0)],
                    ),
                    color_schema.clone(),
                )],
                return_type: "ActorBuilder".into(),
                doc: None,
            }],
        }],
    });

    let doc_a_src = "char(\"akari\").tint(255, 128, 64, 255)\n";
    let doc_other_src = "char(\"mio\").tint(100, 100, 100, 255)\n";
    let mut project = EditorProject::load_embedded_demo();
    project.documents.clear();
    let mut doc_a = ScriptDocument::from_source_lazy("a.hks".into(), doc_a_src.into(), false);
    for i in 0..MAX_DOCUMENT_UNDO_ENTRIES {
        doc_a.undo_stack.push(format!("// undo-{i}\n"));
    }
    doc_a.dirty = false;
    project.documents.insert("a.hks".into(), doc_a);
    project.documents.insert(
        "other.hks".into(),
        ScriptDocument::from_source_lazy("other.hks".into(), doc_other_src.into(), false),
    );

    let mut session = PropertySession::new().with_schema_bundles(vec![sess_bundle]);
    let addr_color = PropertyAddress::new(
        DocumentId::new("a.hks"),
        TargetId::hks_invocation(char_key.clone(), 0..doc_a_src.trim_end().len()),
        PropertyPath::modifier("tint"),
    );
    let addr_picker = test_address("sfxCue");
    let addr_other_scrub = PropertyAddress::new(
        DocumentId::new("other.hks"),
        TargetId::hks_invocation(char_key, 0..doc_other_src.trim_end().len()),
        PropertyPath::modifier("tint"),
    );

    // Start an active live scrub on `addr_other_scrub` (`other.hks`)!
    let other_tok = session.mint_interaction_token();
    session
        .scrub_preview(
            &mut project,
            &addr_other_scrub,
            &color_schema,
            LeafWrite::SetChannels(ChannelEdit::rgba_bytes([10, 20, 30, 255], ChannelMask::RGB)),
            None,
            Some(other_tok),
        )
        .expect("start unrelated scrub on other.hks");
    assert_eq!(session.active_scrub_address(), Some(&addr_other_scrub));

    let mut picker_schema = PropertySchema::new("sfxCue", ValueDomain::String);
    picker_schema.subtype = PropertySubType::AssetPath(AssetKind::Sfx);

    let color_snap = session.read(&project, &addr_color, &color_schema);
    let tok_color_v1 = session.mint_interaction_token();
    let tok_picker_v1 = session.mint_interaction_token();

    // 1. Mount BOTH rows writable at `form_generation = 1`, and open BOTH overlays
    //    (`ColorPanelPopover` on `addr_color` and `Dropdown` on `addr_picker`)!
    let form_writable = UniversalFormSpec {
        form_generation: session.form_generation(),
        sections: vec![UniversalSectionSpec::flat(
            "main",
            vec![
                UniversalRowSpec::new(addr_color.clone(), color_schema.clone(), color_snap.clone())
                    .with_token(tok_color_v1),
                UniversalRowSpec::new(
                    addr_picker.clone(),
                    picker_schema.clone(),
                    literal_snapshot(PropertyLiteral::string("sfx/click"), None),
                )
                .with_token(tok_picker_v1),
            ],
        )],
        schemas: schemas.clone(),
    };
    mount_or_reconcile_universal_form(app.world_mut(), root, form_writable);
    app.world_mut().flush();

    // Open `ColorPanelPopover` first, capture its panel entity, then transition `addr_color`
    // to `Tier5SafeFallback` at the SAME `form_generation` (Case A: unchanged generation)!
    let swatch_ent = app
        .world_mut()
        .query_filtered::<Entity, With<PetalsColorSwatch>>()
        .single(app.world())
        .expect("mounted PetalsColorSwatch");
    app.world_mut().trigger(Activate { entity: swatch_ent });
    app.world_mut().flush();
    let color_popover = *app
        .world_mut()
        .query::<&ColorPanelPopover>()
        .single(app.world())
        .expect("ColorPanelPopover opened");

    let mut tier5_color_schema = color_schema.clone();
    tier5_color_schema.meta.custom_drawer = Some("UnknownColorPlugin".into());
    let mut tier5_picker_schema = picker_schema.clone();
    tier5_picker_schema.meta.custom_drawer = Some("UnknownPickerPlugin".into());

    // Case A: SAME `form_generation` transition to `Tier5SafeFallback` while `ColorPanelPopover` is open!
    let form_tier5_same_gen = UniversalFormSpec {
        form_generation: session.form_generation(),
        sections: vec![UniversalSectionSpec::flat(
            "main",
            vec![
                UniversalRowSpec::new(addr_color.clone(), tier5_color_schema.clone(), color_snap.clone())
                    .with_token(tok_color_v1),
                UniversalRowSpec::new(
                    addr_picker.clone(),
                    picker_schema.clone(),
                    literal_snapshot(PropertyLiteral::string("sfx/click"), None),
                )
                .with_token(tok_picker_v1),
            ],
        )],
        schemas: schemas.clone(),
    };
    mount_or_reconcile_universal_form(app.world_mut(), root, form_tier5_same_gen);
    app.world_mut().flush();

    assert_eq!(
        app.world_mut()
            .query::<&ColorPanelPopover>()
            .iter(app.world())
            .count(),
        0,
        "ColorPanelPopover anchored to row transitioning into Tier5SafeFallback MUST be dismissed"
    );
    // Even if in-flight events target `color_popover.color_panel`, zero edits/cancels emit!
    if app.world().get_entity(color_popover.color_panel).is_ok() {
        app.world_mut().trigger(ColorPanelChange {
            entity: color_popover.color_panel,
            rgba: [0.1, 0.2, 0.3, 1.0],
            committed: true,
            ..Default::default()
        });
        app.world_mut().trigger(ColorPanelCancelled {
            entity: color_popover.color_panel,
            restored_rgba: [1.0, 0.5, 0.25, 1.0],
        });
        app.world_mut().flush();
    }
    assert!(app.world().resource::<RecordedEdits>().0.is_empty());

    // Now open `Dropdown` on `addr_picker`, bump `session.bump_form_generation()` (Case B: bumped generation!),
    // transition `addr_picker` to `Tier5SafeFallback`, and verify dismissal + zero edits + preserved unrelated scrub!
    let picker_trigger = app
        .world_mut()
        .query_filtered::<Entity, With<CatalogPickerDropdownTrigger>>()
        .single(app.world())
        .expect("mounted CatalogPickerDropdownTrigger");
    app.world_mut().trigger(Activate {
        entity: picker_trigger,
    });
    app.world_mut().flush();
    let dd = *app
        .world_mut()
        .query::<&Dropdown>()
        .single(app.world())
        .expect("Catalog picker Dropdown opened");

    let bumped_gen = session.bump_form_generation();
    let tok_color_v2 = session.mint_interaction_token();
    let tok_picker_v2 = session.mint_interaction_token();
    let form_tier5_bumped = UniversalFormSpec {
        form_generation: bumped_gen,
        sections: vec![UniversalSectionSpec::flat(
            "main",
            vec![
                UniversalRowSpec::new(addr_color.clone(), tier5_color_schema, color_snap)
                    .with_token(tok_color_v2),
                UniversalRowSpec::new(
                    addr_picker,
                    tier5_picker_schema,
                    literal_snapshot(PropertyLiteral::string("sfx/click"), None),
                )
                .with_token(tok_picker_v2),
            ],
        )],
        schemas,
    };
    mount_or_reconcile_universal_form(app.world_mut(), root, form_tier5_bumped);
    app.world_mut().flush();

    assert_eq!(
        app.world_mut()
            .query::<&Dropdown>()
            .iter(app.world())
            .count(),
        0,
        "Picker Dropdown anchored to row transitioning into Tier5SafeFallback MUST be dismissed"
    );
    if app.world().get_entity(dd.root).is_ok() {
        app.world_mut().trigger(DropdownSelected {
            entity: dd.root,
            option_id: "sfx/boom".into(),
        });
        app.world_mut().flush();
    }
    assert!(app.world().resource::<RecordedEdits>().0.is_empty());

    // Also verify `PropertySession::cancel_scrub_for` directly: a delayed/stale `CancelScrub` from
    // `addr_color` / `tok_color_v1` NEVER cancels `addr_other_scrub`'s active scrub, and `a.hks`
    // retains its exact source, clean dirty flag, and all 80 Undo entries!
    assert!(!session.cancel_scrub_for(&mut project, &addr_color, Some(tok_color_v1)));
    assert!(!session.cancel_scrub_for(&mut project, &addr_color, Some(tok_color_v2)));
    assert_eq!(session.active_scrub_address(), Some(&addr_other_scrub));
    assert_eq!(
        project.documents["other.hks"].source,
        "char(\"mio\").tint(10, 20, 30, 255)\n",
        "unrelated active scrub preview on other.hks must remain alive and intact"
    );
    let doc_a_after = &project.documents["a.hks"];
    assert_eq!(doc_a_after.source, doc_a_src);
    assert!(!doc_a_after.dirty);
    assert_eq!(doc_a_after.undo_stack.len(), MAX_DOCUMENT_UNDO_ENTRIES);
}

#[test]
fn single_row_dimension_drawer_respects_constraints_raw_spelling_optional_and_fx_revert() {
    use hiraku_petals::{
        DimensionInputState, PetalsDimensionParts, PetalsDimensionUnit, ScalarInputConfig,
        set_dimension_unit,
    };
    use hiraku_schema::{DimensionConstraints, DimensionValue};

    let (mut app, root) = setup_app();
    let registry = app.world().resource::<PropertyDrawerRegistry>().clone();
    let schemas = SchemaCatalog::default();

    let size_schema = PropertySchema::dimension_size("width");
    let bounds_schema = PropertySchema::dimension_bounds("minWidth");
    let pos_schema = PropertySchema::dimension_position("x");
    let mut opt_size_schema = PropertySchema::new(
        "height",
        ValueDomain::Optional(Box::new(PropertySchema::dimension_size("height"))),
    );
    opt_size_schema.subtype = PropertySubType::Dimension(DimensionConstraints::size());

    // 1. Registry routes all Dimension & Optional<Dimension> schemas to Tier 2 Dimension Drawer.
    let size_snap = literal_snapshot(PropertyLiteral::dim_pct(80.0), Some(".pct(80.0)"));
    assert_eq!(
        registry.resolve(&size_schema, &size_snap, &schemas),
        DrawerTier::Tier2Semantic(SemanticDrawerKind::Dimension {
            constraints: DimensionConstraints::size(),
            optional: false,
        })
    );
    assert_eq!(
        registry.resolve(
            &bounds_schema,
            &literal_snapshot(PropertyLiteral::dim_px(120.0), Some("120")),
            &schemas
        ),
        DrawerTier::Tier2Semantic(SemanticDrawerKind::Dimension {
            constraints: DimensionConstraints::bounds(),
            optional: false,
        })
    );
    assert_eq!(
        registry.resolve(
            &pos_schema,
            &literal_snapshot(PropertyLiteral::dim_px(-16.0), Some("-16")),
            &schemas
        ),
        DrawerTier::Tier2Semantic(SemanticDrawerKind::Dimension {
            constraints: DimensionConstraints::position(),
            optional: false,
        })
    );
    let mut omitted_snap = literal_snapshot(PropertyLiteral::Null, None);
    omitted_snap.presence = Presence::Absent;
    assert_eq!(
        registry.resolve(&opt_size_schema, &omitted_snap, &schemas),
        DrawerTier::Tier2Semantic(SemanticDrawerKind::Dimension {
            constraints: DimensionConstraints::size(),
            optional: true,
        })
    );

    // 2. Mount all four rows in one form and verify constraints, raw display text, and Optional distinction.
    let mk_addr = |name: &str| {
        PropertyAddress::new(
            DocumentId::new("ui/dim_test.hks"),
            TargetId::hks_invocation(CallableKey::global(ScriptDomain::Ui, "box"), 0..10),
            PropertyPath::modifier(name),
        )
    };
    let addr_w = mk_addr("width");
    let addr_min = mk_addr("minWidth");
    let addr_x = mk_addr("x");
    let addr_opt_h = mk_addr("height");

    let form = UniversalFormSpec {
        form_generation: 1,
        sections: vec![UniversalSectionSpec::flat(
            "layout",
            vec![
                UniversalRowSpec::new(addr_w.clone(), size_schema, size_snap),
                UniversalRowSpec::new(
                    addr_min.clone(),
                    bounds_schema,
                    literal_snapshot(PropertyLiteral::dim_px(120.0), Some(".px(120.0)")),
                ),
                UniversalRowSpec::new(
                    addr_x.clone(),
                    pos_schema,
                    literal_snapshot(PropertyLiteral::dim_px(-16.0), Some("-16")),
                ),
                UniversalRowSpec::new(addr_opt_h.clone(), opt_size_schema, omitted_snap),
            ],
        )],
        schemas,
    };
    mount_or_reconcile_universal_form(app.world_mut(), root, form);
    app.world_mut().flush();

    let find_dim_in_row = |world: &World, addr: &PropertyAddress| -> Entity {
        let form_state = world.get::<UniversalFormState>(root).unwrap();
        let row = form_state.rows[addr];
        collect_descendants(world, row)
            .into_iter()
            .find(|&e| world.get::<PetalsDimensionParts>(e).is_some())
            .expect("mounted PetalsDimensionInput")
    };

    let dim_w = find_dim_in_row(app.world(), &addr_w);
    let dim_min = find_dim_in_row(app.world(), &addr_min);
    let dim_x = find_dim_in_row(app.world(), &addr_x);
    let dim_opt_h = find_dim_in_row(app.world(), &addr_opt_h);

    // Check raw display text preservation & unit constraints!
    {
        let w = app.world();
        let parts_w = *w.get::<PetalsDimensionParts>(dim_w).unwrap();
        let state_w = w.get::<DimensionInputState>(dim_w).unwrap();
        let cfg_w = w.get::<ScalarInputConfig>(parts_w.scalar.root).unwrap();
        assert_eq!(state_w.unit, PetalsDimensionUnit::Pct);
        assert_eq!(state_w.allowed_units.len(), 6);
        assert_eq!(cfg_w.raw_display_text.as_deref(), Some("80.0"));
        assert_eq!(cfg_w.hard_min, Some(0.0));

        let parts_min = *w.get::<PetalsDimensionParts>(dim_min).unwrap();
        let state_min = w.get::<DimensionInputState>(dim_min).unwrap();
        let cfg_min = w.get::<ScalarInputConfig>(parts_min.scalar.root).unwrap();
        assert_eq!(state_min.allowed_units, PetalsDimensionUnit::NUMERIC_ONLY);
        assert_eq!(cfg_min.raw_display_text.as_deref(), Some("120.0"));
        assert_eq!(cfg_min.hard_min, Some(0.0));

        let parts_x = *w.get::<PetalsDimensionParts>(dim_x).unwrap();
        let state_x = w.get::<DimensionInputState>(dim_x).unwrap();
        let cfg_x = w.get::<ScalarInputConfig>(parts_x.scalar.root).unwrap();
        assert_eq!(state_x.allowed_units, PetalsDimensionUnit::NUMERIC_ONLY);
        assert_eq!(cfg_x.hard_min, None, ".position must allow negative values");

        // Omitted `Optional<Dimension>` is unassigned (`assigned: false`, distinct from explicit `.fit`!).
        let parts_opt = *w.get::<PetalsDimensionParts>(dim_opt_h).unwrap();
        let state_opt = w.get::<DimensionInputState>(dim_opt_h).unwrap();
        let cfg_opt = w.get::<ScalarInputConfig>(parts_opt.scalar.root).unwrap();
        assert!(!cfg_opt.assigned);
        assert_eq!(state_opt.unit, PetalsDimensionUnit::Px);
    }

    // 3. Switching `width` to `.fit` collapses scalar field and emits `PropertyLiteral::Dimension(DimensionValue::Fit)`!
    assert!(set_dimension_unit(
        app.world_mut(),
        dim_w,
        PetalsDimensionUnit::Fit
    ));
    app.world_mut().flush();
    {
        let parts_w = *app.world().get::<PetalsDimensionParts>(dim_w).unwrap();
        assert_eq!(
            app.world().get::<Node>(parts_w.scalar.root).unwrap().display,
            Display::None,
            "scalar field must collapse when unit is .fit"
        );
        let edits = &app.world().resource::<RecordedEdits>().0;
        assert!(
            edits.iter().any(|e| {
                e.address == addr_w
                    && e.action
                        == UniversalPropertyAction::Write(LeafWrite::SetLiteral(
                            PropertyLiteral::Dimension(DimensionValue::Fit),
                        ))
                    && e.committed
            }),
            "expected DimensionValue::Fit commit, got {edits:?}"
        );
    }

    // 4. Attempting to switch `minWidth` (bounds) to `.fit` is rejected by allowed_units!
    assert!(!set_dimension_unit(
        app.world_mut(),
        dim_min,
        PetalsDimensionUnit::Fit
    ));

    // 5. Switching `width` back to `Vw` restores remembered numeric `80.0`!
    assert!(set_dimension_unit(
        app.world_mut(),
        dim_w,
        PetalsDimensionUnit::Vw
    ));
    app.world_mut().flush();
    {
        let edits = &app.world().resource::<RecordedEdits>().0;
        assert!(
            edits.iter().any(|e| {
                e.address == addr_w
                    && e.action
                        == UniversalPropertyAction::Write(LeafWrite::SetLiteral(
                            PropertyLiteral::Dimension(DimensionValue::Vw(80.0)),
                        ))
                    && e.committed
            }),
            "expected DimensionValue::Vw(80.0) restoring last numeric value, got {edits:?}"
        );
    }
}

#[test]
fn p2_9_external_driven_literal_switch_preserves_active_focused_edit_until_blur() {
    let (mut app, root) = setup_app();
    let schemas = test_schema_catalog();
    let addr = test_address("label");

    let driven_snap = PropertySnapshot {
        value: ReadValue::Driven {
            expr_source: "heroName".into(),
            mode: ExpressionMode::ReactiveGetter,
            inferred_type_ok: true,
        },
        presence: Presence::Explicit,
        override_state: OverrideState::ExplicitOverride {
            revert: RevertSemantics::RemoveFluentModifier {
                method: "label".into(),
            },
        },
        capabilities: PropertyCapabilities {
            can_write: true,
            can_revert: true,
            allow_driver: true,
            expression_modes: vec![ExpressionMode::ReactiveGetter],
            ..Default::default()
        },
        diagnostics: vec![],
        anchor: None,
    };

    let form_driven = |gen_num: u64| UniversalFormSpec {
        form_generation: gen_num,
        sections: vec![UniversalSectionSpec::flat(
            "main",
            vec![UniversalRowSpec::new(
                addr.clone(),
                PropertySchema::new("label", ValueDomain::String),
                driven_snap.clone(),
            )],
        )],
        schemas: schemas.clone(),
    };
    let form_literal = |gen_num: u64, val: &str| UniversalFormSpec {
        form_generation: gen_num,
        sections: vec![UniversalSectionSpec::flat(
            "main",
            vec![UniversalRowSpec::new(
                addr.clone(),
                PropertySchema::new("label", ValueDomain::String),
                literal_snapshot(PropertyLiteral::string(val), None),
            )],
        )],
        schemas: schemas.clone(),
    };

    // 1. Mount in `[fx]` driven mode and focus its driven input.
    mount_or_reconcile_universal_form(app.world_mut(), root, form_driven(1));
    app.world_mut().flush();
    let row_ent = app.world().get::<UniversalFormState>(root).unwrap().rows[&addr];
    let driven_input = app
        .world()
        .get::<UniversalRowChromeState>(row_ent)
        .unwrap()
        .driven_input
        .expect("driven input mounted");
    app.world_mut()
        .resource_mut::<InputFocus>()
        .set(driven_input, FocusCause::Navigated);
    app.world_mut()
        .get_mut::<EditableText>(driven_input)
        .unwrap()
        .editor_mut()
        .set_text("uncommitted_expr");

    // 2. External update switches the same writable property to Literal while focused!
    //    The active driven input MUST NOT be despawned or overwritten mid-edit.
    mount_or_reconcile_universal_form(app.world_mut(), root, form_literal(2, "External"));
    app.world_mut().flush();
    assert!(
        app.world().get_entity(driven_input).is_ok(),
        "focused [fx] input must not be despawned on external driven->literal switch"
    );
    assert_eq!(
        app.world()
            .get::<EditableText>(driven_input)
            .unwrap()
            .value()
            .to_string(),
        "uncommitted_expr"
    );
    assert!(
        app.world().get::<PendingUniversalReconcile>(root).is_some(),
        "deferred reconcile must be queued until blur"
    );

    // 3. Blur focus and reconcile again -> now cleanly transitions to Literal mode!
    app.world_mut().resource_mut::<InputFocus>().clear();
    mount_or_reconcile_universal_form(app.world_mut(), root, form_literal(3, "External"));
    app.world_mut().flush();
    let chrome = app.world().get::<UniversalRowChromeState>(row_ent).unwrap();
    assert!(!chrome.is_whole_driven);
    assert!(chrome.driven_container.is_none());

    // 4. Now focus the literal input and externally switch Literal -> Driven!
    //    The active literal value slot MUST NOT be hidden (`Display::None`) mid-edit.
    let lit_input = {
        let w = app.world();
        collect_descendants(w, chrome.value_slot)
            .into_iter()
            .find(|&e| w.get::<EditableText>(e).is_some())
            .expect("literal text input")
    };
    app.world_mut()
        .resource_mut::<InputFocus>()
        .set(lit_input, FocusCause::Navigated);
    mount_or_reconcile_universal_form(app.world_mut(), root, form_driven(4));
    app.world_mut().flush();
    let chrome_after = app.world().get::<UniversalRowChromeState>(row_ent).unwrap();
    assert!(
        !chrome_after.is_whole_driven,
        "focused literal row must defer switching to driven mode until blur"
    );
    assert_eq!(
        app.world().get::<Node>(chrome_after.value_slot).unwrap().display,
        Display::Flex,
        "focused literal value slot must stay visible mid-edit"
    );
}
