use hiraku_schema::{
    ArgProjection, AssetKind, CURRENT_SCHEMA_VERSION, CallableKey, CallableRole, CatalogDomain,
    ColorEncoding, ConditionExpr, ConditionValue, DurationSyntax, EmptyContainerPolicy,
    EnumSchema, EnumSchemaRef, EnumVariantSchema, ExpressionMode, FluentCardinality,
    FluentModifierSchema, InvocationSchema, InvocationVariantSchema, LayoutHint, NumericContract,
    NumericLiteral, NumericPolicy, NumericRange, ParamDecl, ParamId, ParamNames, ParameterOmission,
    PluginSchemaBundle, PreviewCapability, ProjectedProperty, PropertyLiteral, PropertySchema,
    PropertySubType, PropertyUnit, QuickPickSpec, RecordSemantics, RelativePathSegment,
    RelativePropPath, ScalarKind, ScopedCatalogQuery, ScriptDomain, SignatureKey, StageElementKind,
    StructFieldSchema, StructSchema, StructSchemaRef, TruthValue, UiMeta, UnionMemberSchema,
    ValueDomain, eval_condition,
};
use indexmap::IndexMap;

fn make_param(
    index: u16,
    rust_ident: &str,
    external_label: &str,
    display_label: &str,
    type_name: &str,
    domain: ValueDomain,
    omission: ParameterOmission,
) -> ParamDecl {
    ParamDecl {
        id: ParamId(index),
        names: ParamNames::new(rust_ident, external_label, display_label),
        type_name: type_name.to_owned(),
        domain,
        omission,
        expression_modes: vec![ExpressionMode::Immediate],
        is_trailing_callable: false,
    }
}

#[test]
fn numeric_policy_validates_step_finiteness_soft_hard_and_runtime_contracts() {
    // Valid dual-tier policy matching `sound.rs` real 0.0..=1.0 runtime gain contract.
    let valid_gain = NumericPolicy::with_contract(
        NumericRange {
            soft_min: Some(0.0),
            soft_max: Some(0.8),
            hard_min: Some(0.0),
            hard_max: Some(1.0),
            step: 0.01,
            precision: Some(2),
            unit: PropertyUnit::Multiplier,
        },
        NumericContract::bounded(0.0, 1.0),
    );
    assert!(valid_gain.validate().is_ok());

    // Astra §2.2 counterexample 1: authoring hard_max 4.0 violates sound.rs runtime 0.0..=1.0.
    let overbroad_gain = NumericPolicy::with_contract(
        NumericRange {
            soft_min: Some(0.0),
            soft_max: Some(1.0),
            hard_min: Some(0.0),
            hard_max: Some(4.0),
            step: 0.01,
            precision: Some(2),
            unit: PropertyUnit::Multiplier,
        },
        NumericContract::bounded(0.0, 1.0),
    );
    assert!(
        overbroad_gain
            .validate()
            .unwrap_err()
            .message
            .contains("violates runtime_contract max")
    );

    // Astra §2.2 counterexample 2: colorGrade contrast hard 0.0..=2.0 violates -1.0..=1.0.
    let overbroad_contrast = NumericPolicy::with_contract(
        NumericRange {
            soft_min: Some(0.0),
            soft_max: Some(1.0),
            hard_min: Some(0.0),
            hard_max: Some(2.0),
            step: 0.01,
            precision: Some(2),
            unit: PropertyUnit::None,
        },
        NumericContract::bounded(-1.0, 1.0),
    );
    assert!(overbroad_contrast.validate().is_err());

    // Unbounded hard_min (`None`) cannot satisfy a lower-bounded runtime contract (`0.0`).
    let unbounded_hard = NumericPolicy::with_contract(
        NumericRange {
            soft_min: Some(0.0),
            soft_max: Some(1.0),
            hard_min: None,
            hard_max: Some(1.0),
            step: 0.1,
            precision: None,
            unit: PropertyUnit::None,
        },
        NumericContract::bounded(0.0, 1.0),
    );
    assert!(
        unbounded_hard
            .validate()
            .unwrap_err()
            .message
            .contains("unbounded")
    );

    // Invalid steps (`0`, negative, NaN, Inf).
    for bad_step in [0.0, -0.0, -0.05, f64::NAN, f64::INFINITY] {
        let range = NumericRange {
            soft_min: Some(0.0),
            soft_max: Some(1.0),
            hard_min: Some(0.0),
            hard_max: Some(1.0),
            step: bad_step,
            precision: None,
            unit: PropertyUnit::None,
        };
        assert!(range.validate().is_err(), "step {bad_step} must fail");
    }

    // Non-finite bounds & inverted intervals & soft escaping hard.
    let base = NumericRange {
        soft_min: Some(0.0),
        soft_max: Some(1.0),
        hard_min: Some(0.0),
        hard_max: Some(1.0),
        step: 0.1,
        precision: None,
        unit: PropertyUnit::None,
    };
    assert!(NumericRange { soft_min: Some(f64::NAN), ..base }.validate().is_err());
    assert!(NumericRange { hard_max: Some(f64::INFINITY), ..base }.validate().is_err());
    assert!(NumericRange { soft_min: Some(2.0), soft_max: Some(1.0), ..base }.validate().is_err());
    assert!(NumericRange { hard_min: Some(2.0), hard_max: Some(1.0), ..base }.validate().is_err());
    assert!(NumericRange { soft_min: Some(-0.5), ..base }.validate().is_err());
    assert!(NumericRange { soft_max: Some(1.5), ..base }.validate().is_err());
    assert!(
        NumericRange {
            soft_min: Some(2.0),
            soft_max: None,
            hard_min: Some(0.0),
            hard_max: Some(1.0),
            ..base
        }
        .validate()
        .is_err()
    );

    // Integer domains reject fractional steps or non-zero decimal precision (§6.2).
    let mut int_prop = PropertySchema::new("red", ValueDomain::Int);
    int_prop.numeric = Some(NumericPolicy::authoring_only(NumericRange {
        soft_min: Some(0.0),
        soft_max: Some(255.0),
        hard_min: Some(0.0),
        hard_max: Some(255.0),
        step: 0.5,
        precision: None,
        unit: PropertyUnit::None,
    }));
    assert!(int_prop.validate().is_err());

    int_prop.numeric = Some(NumericPolicy::authoring_only(NumericRange {
        soft_min: Some(0.0),
        soft_max: Some(255.0),
        hard_min: Some(0.0),
        hard_max: Some(255.0),
        step: 1.0,
        precision: Some(2),
        unit: PropertyUnit::None,
    }));
    assert!(int_prop.validate().is_err());

    int_prop.numeric = Some(NumericPolicy::with_contract(
        NumericRange {
            soft_min: Some(0.0),
            soft_max: Some(255.0),
            hard_min: Some(0.0),
            hard_max: Some(255.0),
            step: 1.0,
            precision: Some(0),
            unit: PropertyUnit::None,
        },
        NumericContract::bounded(0.0, 255.0),
    ));
    assert!(int_prop.validate().is_ok());
}

#[test]
fn three_valued_condition_evaluator_handles_driven_unknowns_and_128bit_integers() {
    let time_path = RelativePropPath::from("../time");
    assert_eq!(
        time_path.segments().collect::<Vec<_>>(),
        vec![RelativePathSegment::Parent, RelativePathSegment::Named("time")]
    );

    let easing_active = ConditionExpr::Gt(time_path.clone(), NumericLiteral::DurationMs(0.0));
    let time_is_set = ConditionExpr::IsSet(time_path.clone());

    // 1. Driven `.time(dynamicDuration)` -> value comparison is Unknown, but IsSet is True!
    let driven_env = |path: &RelativePropPath| {
        assert_eq!(path, &time_path);
        ConditionValue::driven()
    };
    let active_outcome = eval_condition(&easing_active, &driven_env);
    assert_eq!(active_outcome, TruthValue::Unknown);
    assert!(active_outcome.is_visible_by_default());
    assert_eq!(eval_condition(&time_is_set, &driven_env), TruthValue::True);

    // 2. Unset `.time` with effective default 0ms -> Gt(0) is False, IsSet is False.
    let unset_zero = |_: &RelativePropPath| {
        ConditionValue::unset_with_default(PropertyLiteral::duration_ms(0.0))
    };
    assert_eq!(eval_condition(&easing_active, &unset_zero), TruthValue::False);
    assert_eq!(eval_condition(&time_is_set, &unset_zero), TruthValue::False);

    // 3. Kleene K3 short-circuiting: `False && Unknown == False`, `True || Unknown == True`, `!Unknown == Unknown`.
    let hdr_eq_true = ConditionExpr::Eq("../hdr".into(), PropertyLiteral::bool(true));
    let mode_variant = ConditionExpr::VariantIs("../blendSpace".into(), "srgb".into());
    let combined_and = ConditionExpr::And(vec![hdr_eq_true.clone(), easing_active.clone()]);
    let combined_or = ConditionExpr::Or(vec![mode_variant.clone(), easing_active.clone()]);
    let negated_unknown = ConditionExpr::Not(Box::new(easing_active.clone()));

    let mixed_env = |path: &RelativePropPath| match path.as_str() {
        "../hdr" => ConditionValue::Known(PropertyLiteral::bool(false)),
        "../blendSpace" => ConditionValue::Known(PropertyLiteral::unit_enum("srgb")),
        "../time" => ConditionValue::driven(),
        _ => ConditionValue::unset(),
    };
    assert_eq!(eval_condition(&combined_and, &mixed_env), TruthValue::False);
    assert_eq!(eval_condition(&combined_or, &mixed_env), TruthValue::True);
    assert_eq!(eval_condition(&negated_unknown, &mixed_env), TruthValue::Unknown);

    // 4. Exact integer comparisons above 2^53 where `f64` would collide (`9007199254740993 == 9007199254740992` in f64!).
    let two_pow_53 = 9_007_199_254_740_992_i64;
    let two_pow_53_plus_1 = 9_007_199_254_740_993_i64;
    assert_eq!(two_pow_53 as f64, two_pow_53_plus_1 as f64);

    let gt_large = ConditionExpr::Gt("seed".into(), NumericLiteral::Int(two_pow_53));
    let eq_large = ConditionExpr::Eq("seed".into(), PropertyLiteral::int(two_pow_53));
    let ne_large = ConditionExpr::Ne("seed".into(), PropertyLiteral::int(two_pow_53));
    let large_env =
        |_: &RelativePropPath| ConditionValue::Known(PropertyLiteral::int(two_pow_53_plus_1));
    assert_eq!(eval_condition(&gt_large, &large_env), TruthValue::True);
    assert_eq!(eval_condition(&eq_large, &large_env), TruthValue::False);
    assert_eq!(eval_condition(&ne_large, &large_env), TruthValue::True);

    // Cross-sign u64::MAX > i64::MAX exact comparison.
    let gt_i64_max = ConditionExpr::Gt("uid".into(), NumericLiteral::Int(i64::MAX));
    let u64_env = |_: &RelativePropPath| ConditionValue::Known(PropertyLiteral::uint(u64::MAX));
    assert_eq!(eval_condition(&gt_i64_max, &u64_env), TruthValue::True);
}

#[test]
fn formal_param_id_projections_enforce_coverage_disjointness_and_callable_rules() {
    // `ActorBuilder::colorGrade(red, green, blue, alpha, brightness = 0.0, contrast = 0.0)`
    // 6 physical parameters -> 3 logical projected Inspector properties.
    let params = vec![
        make_param(0, "red", "red", "Red", "Int", ValueDomain::Int, ParameterOmission::Required),
        make_param(1, "green", "green", "Green", "Int", ValueDomain::Int, ParameterOmission::Required),
        make_param(2, "blue", "blue", "Blue", "Int", ValueDomain::Int, ParameterOmission::Required),
        make_param(3, "alpha", "alpha", "Alpha", "Int", ValueDomain::Int, ParameterOmission::Required),
        make_param(
            4,
            "brightness",
            "brightness",
            "Brightness",
            "Float",
            ValueDomain::Float,
            ParameterOmission::DefaultConst(PropertyLiteral::float(0.0)),
        ),
        make_param(
            5,
            "contrast",
            "contrast",
            "Contrast",
            "Float",
            ValueDomain::Float,
            ParameterOmission::DefaultConst(PropertyLiteral::float(0.0)),
        ),
    ];

    let mut tint_prop = PropertySchema::new("tint", ValueDomain::Color);
    tint_prop.subtype = PropertySubType::ColorSrgb {
        alpha: true,
        encoding: ColorEncoding::Byte255,
    };

    let mut variant = InvocationVariantSchema {
        signature: SignatureKey::from("colorGrade(Int,Int,Int,Int,Float,Float)"),
        params,
        projections: vec![
            ProjectedProperty::new(
                ArgProjection::composite_slice(
                    ParamId(0),
                    [("R", 255.0), ("G", 255.0), ("B", 255.0), ("A", 255.0)],
                ),
                tint_prop,
            ),
            ProjectedProperty::new(
                ArgProjection::single(ParamId(4)),
                PropertySchema::new("brightness", ValueDomain::Float),
            ),
        ],
        return_type: "ActorBuilder".into(),
        doc: None,
    };

    // Valid partial projection passes `validate()`, but `validate_complete_coverage()` flags `ParamId(5)`.
    assert!(variant.validate().is_ok());
    assert!(!variant.has_complete_param_coverage());
    assert_eq!(variant.unprojected_value_params(), vec![ParamId(5)]);
    assert!(variant.validate_complete_coverage().is_err());

    // Adding `ParamId(5)` achieves 100% coverage with 3 logical properties.
    variant.projections.push(ProjectedProperty::new(
        ArgProjection::single(ParamId(5)),
        PropertySchema::new("contrast", ValueDomain::Float),
    ));
    assert_eq!(variant.logical_property_count(), 3);
    assert!(variant.has_complete_param_coverage());
    assert!(variant.validate_complete_coverage().is_ok());

    // Overlapping projection claiming `ParamId(2)` again must fail validation.
    let mut overlapping = variant.clone();
    overlapping.projections.push(ProjectedProperty::new(
        ArgProjection::single(ParamId(2)),
        PropertySchema::new("duplicateBlue", ValueDomain::Int),
    ));
    assert!(
        overlapping
            .validate()
            .unwrap_err()
            .message
            .contains("multiple projections")
    );

    // Trailing callable body exception (§4.4): allowed as required final parameter after defaulted
    // parameter, excluded from value-projection coverage, and forbidden as a projection target.
    let mut body_param = make_param(
        1,
        "body",
        "body",
        "Body",
        "() -> Unit",
        ValueDomain::String,
        ParameterOmission::Required,
    );
    body_param.is_trailing_callable = true;

    let scoped_variant = InvocationVariantSchema {
        signature: SignatureKey::from("withInput(InputPatch,()->Unit)"),
        params: vec![
            make_param(
                0,
                "patch",
                "patch",
                "Patch",
                "InputPatch",
                ValueDomain::Struct("InputPatch".into()),
                ParameterOmission::DefaultConst(PropertyLiteral::Record(IndexMap::new())),
            ),
            body_param.clone(),
        ],
        projections: vec![ProjectedProperty::new(
            ArgProjection::record_expand(ParamId(0), "InputPatch"),
            PropertySchema::new("patch", ValueDomain::Struct("InputPatch".into())),
        )],
        return_type: "Unit".into(),
        doc: None,
    };
    assert!(scoped_variant.validate_complete_coverage().is_ok());

    // Attempting to project the trailing callable body must fail.
    let mut bad_body_proj = scoped_variant.clone();
    bad_body_proj.projections.push(ProjectedProperty::new(
        ArgProjection::single(ParamId(1)),
        PropertySchema::new("body", ValueDomain::String),
    ));
    assert!(bad_body_proj.validate().is_err());

    // Non-callable required parameter after a defaulted parameter must fail (§4.4).
    let illegal_middle_default = InvocationVariantSchema {
        signature: SignatureKey::from("bad(Int,Int)"),
        params: vec![
            make_param(
                0,
                "a",
                "a",
                "A",
                "Int",
                ValueDomain::Int,
                ParameterOmission::DefaultConst(PropertyLiteral::int(1)),
            ),
            make_param(
                1,
                "b",
                "b",
                "B",
                "Int",
                ValueDomain::Int,
                ParameterOmission::Required,
            ),
        ],
        projections: Vec::new(),
        return_type: "Unit".into(),
        doc: None,
    };
    assert!(
        illegal_middle_default
            .validate()
            .unwrap_err()
            .message
            .contains("cannot follow an omittable parameter")
    );
}

#[test]
fn large_i64_u64_precision_and_none_vs_null_roundtrip_across_json_hson_and_bhson() {
    let tricky_integers = [
        NumericLiteral::Int(9_007_199_254_740_993),  // 2^53 + 1
        NumericLiteral::Int(-9_007_199_254_740_993), // -(2^53 + 1)
        NumericLiteral::Int(i64::MIN),
        NumericLiteral::Int(i64::MAX),
        NumericLiteral::UInt(u64::MAX),
    ];

    assert_eq!(tricky_integers[0].as_f64_exact(), None);
    assert_eq!(
        tricky_integers[0].as_i64_exact(),
        Some(9_007_199_254_740_993)
    );
    assert_eq!(tricky_integers[4].as_u64_exact(), Some(u64::MAX));

    let vector_lit = PropertyLiteral::Vector(tricky_integers.to_vec());

    // JSON roundtrip
    let json = serde_json::to_string(&vector_lit).expect("json encode");
    let from_json: PropertyLiteral = serde_json::from_str(&json).expect("json decode");
    assert_eq!(from_json, vector_lit);

    // HSON text roundtrip
    let hson = hiraku_hson::to_string(&vector_lit).expect("hson encode");
    let from_hson: PropertyLiteral = hiraku_hson::from_str(&hson).expect("hson decode");
    assert_eq!(from_hson, vector_lit);

    // BHSON binary roundtrip
    let bhson = hiraku_hson::bhson::to_vec(&vector_lit).expect("bhson encode");
    let from_bhson: PropertyLiteral =
        hiraku_hson::bhson::from_slice(&bhson).expect("bhson decode");
    assert_eq!(from_bhson, vector_lit);

    // Invariant 5 (§11): `None` (absent seed) vs `Some(PropertyLiteral::Null)` (explicit null seed)
    // must never alias in JSON, HSON, or BHSON.
    let meta_absent = UiMeta {
        label: "Clip".into(),
        suggested_value: None,
        ..UiMeta::default()
    };
    let meta_null = UiMeta {
        label: "Clip".into(),
        suggested_value: Some(PropertyLiteral::Null),
        ..UiMeta::default()
    };
    assert_ne!(meta_absent, meta_null);

    for (expected, name) in [(&meta_absent, "absent"), (&meta_null, "explicit_null")] {
        let j: UiMeta =
            serde_json::from_str(&serde_json::to_string(expected).unwrap()).expect(name);
        let h: UiMeta =
            hiraku_hson::from_str(&hiraku_hson::to_string(expected).unwrap()).expect(name);
        let b: UiMeta =
            hiraku_hson::bhson::from_slice(&hiraku_hson::bhson::to_vec(expected).unwrap())
                .expect(name);
        assert_eq!(&j, expected, "{name} JSON");
        assert_eq!(&h, expected, "{name} HSON");
        assert_eq!(&b, expected, "{name} BHSON");
    }
}

#[test]
fn full_plugin_schema_bundle_validates_and_roundtrips_json_hson_bhson() {
    let mut bundle = PluginSchemaBundle::new("hiraku.core.preview", "0.4.4");
    bundle.required_host_capabilities = vec!["story.stage".into(), "ui.reactive".into()];

    // 1. Enums: unit enum (`Easing`) and payload constructor enum (`UiOffset`: `.abs(x, y)` | `.rel(x, y)`).
    let easing_enum = EnumSchema {
        id: EnumSchemaRef::from("Easing"),
        public_name: "Easing".into(),
        domain: ScriptDomain::Story,
        module: None,
        doc: Some("Transition interpolation curve.".into()),
        variants: vec![
            EnumVariantSchema::unit("linear", "Linear"),
            EnumVariantSchema::unit("quadOut", "Quad Out"),
        ],
    };
    let mut abs_x = PropertySchema::new("x", ValueDomain::Float);
    abs_x.subtype = PropertySubType::Pixel;
    let mut abs_y = PropertySchema::new("y", ValueDomain::Float);
    abs_y.subtype = PropertySubType::Pixel;
    let ui_offset_enum = EnumSchema {
        id: EnumSchemaRef::from("UiOffset"),
        public_name: "UiOffset".into(),
        domain: ScriptDomain::Ui,
        module: Some("ui".into()),
        doc: None,
        variants: vec![EnumVariantSchema {
            name: "abs".into(),
            label: "Abs (px)".into(),
            doc: None,
            payload: vec![abs_x, abs_y],
        }],
    };
    bundle.enums.insert(easing_enum.id.clone(), easing_enum);
    bundle
        .enums
        .insert(ui_offset_enum.id.clone(), ui_offset_enum);

    // 2. Structs (§5.5 P0): `InputPatch` (`SparseMerge`) vs `InputPermissions` (`ReplaceWithDefaults` + `Preserve`).
    let permissions_struct = StructSchema {
        id: StructSchemaRef::from("InputPermissions"),
        public_name: "InputPermissions".into(),
        domain: ScriptDomain::Story,
        module: Some("story".into()),
        doc: None,
        semantics: RecordSemantics::ReplaceWithDefaults,
        empty_container_policy: EmptyContainerPolicy::Preserve,
        fields: vec![StructFieldSchema {
            name: "advance".into(),
            property: PropertySchema::new("advance", ValueDomain::Bool),
            required: false,
            default_const: Some(PropertyLiteral::bool(true)),
        }],
    };

    let mut perms_prop = PropertySchema::new(
        "permissions",
        ValueDomain::Struct(StructSchemaRef::from("InputPermissions")),
    );
    perms_prop.empty_container_policy = EmptyContainerPolicy::Preserve;

    let mut enabled_prop = PropertySchema::new("enabled", ValueDomain::Optional(Box::new(
        PropertySchema::new("enabledInner", ValueDomain::Bool),
    )));
    enabled_prop.meta.allow_driver = true;
    enabled_prop.meta.expression_modes = vec![ExpressionMode::Immediate];

    let input_patch_struct = StructSchema {
        id: StructSchemaRef::from("InputPatch"),
        public_name: "InputPatch".into(),
        domain: ScriptDomain::Story,
        module: Some("story".into()),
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
                property: perms_prop,
                required: false,
                default_const: None,
            },
        ],
    };
    bundle
        .structs
        .insert(permissions_struct.id.clone(), permissions_struct);
    bundle
        .structs
        .insert(input_patch_struct.id.clone(), input_patch_struct);

    // 3. Invocation with distinct overloads, Union (`Point | ActorSlot`), ScopedCatalog, and FluentModifiers.
    let mut actor_id_prop = PropertySchema::new("name", ValueDomain::String);
    actor_id_prop.subtype = PropertySubType::CatalogSymbol(CatalogDomain::CharacterId);
    actor_id_prop.meta = UiMeta {
        label: "Character".into(),
        placeholder: Some("character_id".into()),
        layout: LayoutHint::StandardRow,
        preview: PreviewCapability::LiveOverride,
        ..UiMeta::default()
    };

    let mut pose_prop = PropertySchema::new("pose", ValueDomain::String);
    pose_prop.subtype = PropertySubType::ScopedCatalog(ScopedCatalogQuery::CharacterPose {
        actor_source: RelativePropPath::from("../name"),
    });

    let pose_modifier = FluentModifierSchema {
        method_name: "pose".into(),
        receiver_type: "ActorBuilder".into(),
        return_type: "ActorBuilder".into(),
        label: "Poses".into(),
        group: Some("Character".into()),
        doc: Some("Appends a character pose.".into()),
        pinned: true,
        cardinality: FluentCardinality::OrderedList,
        order: 10,
        is_terminal: false,
        is_statement_commit: false,
        preview: PreviewCapability::LiveOverride,
        visible_when: None,
        enabled_when: None,
        active_when: None,
        overloads: vec![InvocationVariantSchema {
            signature: SignatureKey::from("ActorBuilder::pose(String)"),
            params: vec![make_param(
                0,
                "value",
                "value",
                "Pose",
                "String",
                ValueDomain::String,
                ParameterOmission::Required,
            )],
            projections: vec![ProjectedProperty::new(
                ArgProjection::single(ParamId(0)),
                pose_prop,
            )],
            return_type: "ActorBuilder".into(),
            doc: None,
        }],
    };

    let at_union_domain = ValueDomain::Union {
        members: vec![
            UnionMemberSchema {
                member_id: "point2d".into(),
                label: "Point (x, y)".into(),
                schema: PropertySchema {
                    id: "point".into(),
                    domain: ValueDomain::VecN {
                        dim: 2,
                        scalar: ScalarKind::Float,
                    },
                    subtype: PropertySubType::Vec2Position,
                    numeric: None,
                    empty_container_policy: EmptyContainerPolicy::Preserve,
                    meta: UiMeta::default(),
                },
            },
            UnionMemberSchema {
                member_id: "slot".into(),
                label: "Stage Slot".into(),
                schema: PropertySchema {
                    id: "slot".into(),
                    domain: ValueDomain::String,
                    subtype: PropertySubType::ScopedCatalog(ScopedCatalogQuery::StageElement {
                        stage_source: "../stage".into(),
                        element_kind: StageElementKind::Anchor,
                    }),
                    numeric: None,
                    empty_container_policy: EmptyContainerPolicy::Preserve,
                    meta: UiMeta::default(),
                },
            },
        ],
    };

    let mut time_prop = PropertySchema::new("duration", ValueDomain::Float);
    time_prop.subtype = PropertySubType::DurationSec {
        literal_syntax: DurationSyntax::HksSuffixed,
    };
    // Suggested UI seed `300ms` (distinct from semantic `ParameterOmission::Required` on `.time(d)`!).
    time_prop.meta.suggested_value = Some(PropertyLiteral::duration_ms(300.0));
    time_prop.meta.quick_picks = vec![QuickPickSpec {
        label: "300ms".into(),
        value: PropertyLiteral::duration_ms(300.0),
        badge: None,
    }];

    let at_modifier = FluentModifierSchema {
        method_name: "at".into(),
        receiver_type: "ActorBuilder".into(),
        return_type: "ActorBuilder".into(),
        label: "Position".into(),
        group: Some("Transform".into()),
        doc: None,
        pinned: true,
        cardinality: FluentCardinality::Singleton,
        order: 20,
        is_terminal: false,
        is_statement_commit: false,
        preview: PreviewCapability::LiveOverride,
        visible_when: None,
        enabled_when: None,
        active_when: None,
        overloads: vec![InvocationVariantSchema {
            signature: SignatureKey::from("ActorBuilder::at(Point|ActorSlot)"),
            params: vec![make_param(
                0,
                "target",
                "target",
                "Position",
                "Point | ActorSlot",
                at_union_domain.clone(),
                ParameterOmission::Required,
            )],
            projections: vec![ProjectedProperty::new(
                ArgProjection::single(ParamId(0)),
                PropertySchema::new("position", at_union_domain),
            )],
            return_type: "ActorBuilder".into(),
            doc: None,
        }],
    };

    let time_modifier = FluentModifierSchema {
        method_name: "time".into(),
        receiver_type: "ActorBuilder".into(),
        return_type: "ActorBuilder".into(),
        label: "Duration".into(),
        group: Some("Timing".into()),
        doc: None,
        pinned: true,
        cardinality: FluentCardinality::Singleton,
        order: 60,
        is_terminal: false,
        is_statement_commit: false,
        preview: PreviewCapability::LocalOnly,
        visible_when: None,
        enabled_when: None,
        active_when: None,
        overloads: vec![InvocationVariantSchema {
            signature: SignatureKey::from("ActorBuilder::time(Duration)"),
            params: vec![make_param(
                0,
                "duration",
                "duration",
                "Duration",
                "Duration",
                ValueDomain::Float,
                ParameterOmission::Required,
            )],
            projections: vec![ProjectedProperty::new(
                ArgProjection::single(ParamId(0)),
                time_prop,
            )],
            return_type: "ActorBuilder".into(),
            doc: None,
        }],
    };

    let easing_modifier = FluentModifierSchema {
        method_name: "easing".into(),
        receiver_type: "ActorBuilder".into(),
        return_type: "ActorBuilder".into(),
        label: "Easing".into(),
        group: Some("Timing".into()),
        doc: None,
        pinned: false,
        cardinality: FluentCardinality::Singleton,
        order: 62,
        is_terminal: false,
        is_statement_commit: false,
        preview: PreviewCapability::LocalOnly,
        visible_when: None,
        enabled_when: None,
        active_when: Some(ConditionExpr::Gt(
            "../time".into(),
            NumericLiteral::DurationMs(0.0),
        )),
        overloads: vec![InvocationVariantSchema {
            signature: SignatureKey::from("ActorBuilder::easing(Easing)"),
            params: vec![make_param(
                0,
                "easing",
                "easing",
                "Easing",
                "Easing",
                ValueDomain::Enum("Easing".into()),
                ParameterOmission::Required,
            )],
            projections: vec![ProjectedProperty::new(
                ArgProjection::single(ParamId(0)),
                {
                    let mut p = PropertySchema::new("easing", ValueDomain::Enum("Easing".into()));
                    p.subtype = PropertySubType::Easing;
                    p
                },
            )],
            return_type: "ActorBuilder".into(),
            doc: None,
        }],
    };

    let char_invocation = InvocationSchema {
        callable: CallableKey::global(ScriptDomain::Story, "char"),
        display_name: "Character".into(),
        category: Some("Character".into()),
        icon: Some("user".into()),
        doc: Some("Targets a character actor on stage.".into()),
        role: CallableRole::Ordinary,
        is_awaitable: true,
        is_statement_commit: true,
        preview: PreviewCapability::LiveOverride,
        overloads: vec![InvocationVariantSchema {
            signature: SignatureKey::from("char(String)"),
            params: vec![make_param(
                0,
                "name",
                "name",
                "Character",
                "String",
                ValueDomain::String,
                ParameterOmission::Required,
            )],
            projections: vec![ProjectedProperty::new(
                ArgProjection::single(ParamId(0)),
                actor_id_prop,
            )],
            return_type: "Actor".into(),
            doc: None,
        }],
        fluent_modifiers: vec![pose_modifier, at_modifier, time_modifier, easing_modifier],
    };

    // Also include a Data/asset property with `AssetPath`, `ColorLinear`, `List`, and `Map`.
    let mut bg_prop = PropertySchema::new("texture", ValueDomain::String);
    bg_prop.subtype = PropertySubType::AssetPath(AssetKind::Texture);
    let mut hdr_light = PropertySchema::new("lightColor", ValueDomain::Color);
    hdr_light.subtype = PropertySubType::ColorLinear {
        alpha: false,
        hdr: true,
        encoding: ColorEncoding::Float01,
    };
    let voice_volumes = PropertySchema::new(
        "characterVoiceVolumes",
        ValueDomain::Map {
            key_subtype: PropertySubType::CatalogSymbol(CatalogDomain::CharacterId),
            value: Box::new({
                let mut v = PropertySchema::new("volume", ValueDomain::Float);
                v.subtype = PropertySubType::Factor;
                v
            }),
        },
    );
    let tag_list = PropertySchema::new(
        "tags",
        ValueDomain::List {
            item: Box::new(PropertySchema::new("tag", ValueDomain::String)),
            min_len: Some(0),
            max_len: Some(32),
        },
    );
    let settings_struct = StructSchema {
        id: StructSchemaRef::from("DataSettings"),
        public_name: "DataSettings".into(),
        domain: ScriptDomain::Data,
        module: None,
        doc: None,
        semantics: RecordSemantics::Complete,
        empty_container_policy: EmptyContainerPolicy::PruneIfEquivalentToAbsent,
        fields: vec![
            StructFieldSchema {
                name: "defaultBg".into(),
                property: bg_prop,
                required: false,
                default_const: None,
            },
            StructFieldSchema {
                name: "keyLight".into(),
                property: hdr_light,
                required: true,
                default_const: Some(PropertyLiteral::Vector(vec![
                    NumericLiteral::Float(1.0),
                    NumericLiteral::Float(0.95),
                    NumericLiteral::Float(0.9),
                ])),
            },
            StructFieldSchema {
                name: "characterVoiceVolumes".into(),
                property: voice_volumes,
                required: false,
                default_const: None,
            },
            StructFieldSchema {
                name: "tags".into(),
                property: tag_list,
                required: false,
                default_const: None,
            },
        ],
    };
    bundle
        .structs
        .insert(settings_struct.id.clone(), settings_struct);
    bundle.invocations.push(char_invocation);

    assert_eq!(bundle.schema_version, CURRENT_SCHEMA_VERSION);
    bundle
        .validate_self_contained()
        .expect("complete bundle must validate as self-contained");

    // JSON roundtrip
    let json_text = serde_json::to_string_pretty(&bundle).expect("bundle to JSON");
    let json_back: PluginSchemaBundle =
        serde_json::from_str(&json_text).expect("bundle from JSON");
    assert_eq!(json_back, bundle);

    // HSON roundtrip + spanned parse check on emitted HSON
    let hson_text = bundle.to_hson_string().expect("bundle to HSON");
    let spanned_bundle =
        hiraku_hson::parse_spanned(&hson_text).expect("emitted HSON must parse_spanned");
    assert!(spanned_bundle.as_map().unwrap().contains_key("invocations"));
    let hson_back = PluginSchemaBundle::from_hson_str(&hson_text).expect("bundle from HSON");
    assert_eq!(hson_back, bundle);

    // BHSON roundtrip
    let bhson_bytes = bundle.to_bhson_vec().expect("bundle to BHSON");
    let bhson_back =
        PluginSchemaBundle::from_bhson_slice(&bhson_bytes).expect("bundle from BHSON");
    assert_eq!(bhson_back, bundle);

    // External host reference check: `validate()` allows host enum refs, `validate_self_contained()` flags missing refs.
    let mut external_ref_bundle = bundle.clone();
    external_ref_bundle.enums.shift_remove(&EnumSchemaRef::from("Easing"));
    assert!(external_ref_bundle.validate().is_ok());
    assert!(external_ref_bundle.validate_self_contained().is_err());
}

#[test]
fn dimension_units_values_canonical_spelling_and_parsing_contracts() {
    use hiraku_schema::{
        DimensionConstraints, DimensionEnumQualifier, DimensionPxSpelling, DimensionSpelling,
        DimensionUnit, DimensionValue,
    };

    assert_eq!(
        DimensionUnit::ALL,
        [
            DimensionUnit::Fit,
            DimensionUnit::Fill,
            DimensionUnit::Px,
            DimensionUnit::Pct,
            DimensionUnit::Vw,
            DimensionUnit::Vh,
        ]
    );
    assert_eq!(
        DimensionUnit::NUMERIC_ONLY,
        [
            DimensionUnit::Px,
            DimensionUnit::Pct,
            DimensionUnit::Vw,
            DimensionUnit::Vh,
        ]
    );
    assert!(DimensionUnit::Fit.is_keyword());
    assert!(DimensionUnit::Fill.is_keyword());
    assert!(DimensionUnit::Px.takes_number());
    assert!(DimensionUnit::Pct.takes_number());
    assert!(DimensionUnit::Vw.takes_number());
    assert!(DimensionUnit::Vh.takes_number());

    assert_eq!(DimensionUnit::from_variant_name(".fit"), Some(DimensionUnit::Fit));
    assert_eq!(DimensionUnit::from_variant_name("Length.fill"), Some(DimensionUnit::Fill));
    assert_eq!(DimensionUnit::from_variant_name("pct"), Some(DimensionUnit::Pct));
    assert_eq!(DimensionUnit::from_short_label("%"), Some(DimensionUnit::Pct));
    assert_eq!(DimensionUnit::from_short_label("% Parent"), Some(DimensionUnit::Pct));
    assert_eq!(DimensionUnit::from_variant_name("unknown"), None);

    // Canonical HKS spelling for every unit.
    assert_eq!(DimensionValue::fit().to_hks_canonical(), ".fit");
    assert_eq!(DimensionValue::fill().to_hks_canonical(), ".fill");
    assert_eq!(DimensionValue::px(320.0).to_hks_canonical(), "320");
    assert_eq!(DimensionValue::px(12.5).to_hks_canonical(), "12.5");
    assert_eq!(DimensionValue::px(-0.0).to_hks_canonical(), "0");
    assert_eq!(DimensionValue::pct(80.0).to_hks_canonical(), ".pct(80)");
    assert_eq!(DimensionValue::pct(33.333333).to_hks_canonical(), ".pct(33.333333)");
    assert_eq!(DimensionValue::vw(85.0).to_hks_canonical(), ".vw(85)");
    assert_eq!(DimensionValue::vh(24.0).to_hks_canonical(), ".vh(24)");

    // Exact round-trip formatting vs explicit tolerance noise cleaning (P1-15).
    assert_eq!(
        DimensionValue::px(0.0000004).to_hks_canonical(),
        "0.0000004"
    );
    assert_eq!(
        DimensionValue::pct(1.23456789).to_hks_canonical(),
        ".pct(1.23456789)"
    );
    assert_eq!(
        DimensionValue::px(1e308).to_hks_canonical(),
        "1e308"
    );
    assert_eq!(
        DimensionValue::parse_hks(&DimensionValue::px(1e308).to_hks_canonical()),
        Some(DimensionValue::px(1e308))
    );
    assert_eq!(
        hiraku_schema::format_dimension_number_with_tolerance(1.0 + 0.1 + 0.1, 6),
        "1.2"
    );
    assert_eq!(
        hiraku_schema::format_dimension_number_with_tolerance(1e308, 6),
        "1e308"
    );

    // Spelling preservation: bare number vs `.px(...)` vs `Length.px(...)` and `Length.*`.
    assert_eq!(
        DimensionValue::px(400.0).to_hks_preserving_raw(Some("320")),
        "400"
    );
    assert_eq!(
        DimensionValue::px(400.0).to_hks_preserving_raw(Some(".px(320)")),
        ".px(400)"
    );
    assert_eq!(
        DimensionValue::px(400.0).to_hks_preserving_raw(Some("Length.px(320)")),
        "Length.px(400)"
    );
    assert_eq!(
        DimensionValue::pct(60.0).to_hks_preserving_raw(Some("Length.pct(80)")),
        "Length.pct(60)"
    );
    assert_eq!(
        DimensionValue::fit().to_hks_preserving_raw(Some("Length.fill")),
        "Length.fit"
    );

    // Parsing all valid forms + spelling detection.
    assert_eq!(
        DimensionValue::parse_hks_with_spelling("320"),
        Some((
            DimensionValue::Px(320.0),
            DimensionSpelling {
                px: DimensionPxSpelling::BareNumber,
                qualifier: DimensionEnumQualifier::DotShorthand,
            }
        ))
    );
    assert_eq!(
        DimensionValue::parse_hks_with_spelling("-16.5"),
        Some((DimensionValue::Px(-16.5), DimensionSpelling::canonical()))
    );
    assert_eq!(
        DimensionValue::parse_hks_with_spelling(".px(240)"),
        Some((
            DimensionValue::Px(240.0),
            DimensionSpelling {
                px: DimensionPxSpelling::DotPx,
                qualifier: DimensionEnumQualifier::DotShorthand,
            }
        ))
    );
    assert_eq!(
        DimensionValue::parse_hks_with_spelling("Length.vw(85)"),
        Some((
            DimensionValue::Vw(85.0),
            DimensionSpelling {
                px: DimensionPxSpelling::BareNumber,
                qualifier: DimensionEnumQualifier::TypeQualified,
            }
        ))
    );
    assert_eq!(DimensionValue::parse_hks(".vh(24)"), Some(DimensionValue::Vh(24.0)));
    assert_eq!(DimensionValue::parse_hks(".fit"), Some(DimensionValue::Fit));
    assert_eq!(DimensionValue::parse_hks("Length.fill"), Some(DimensionValue::Fill));

    // Reject invalid / non-finite / malformed inputs.
    for bad in ["", "NaN", "inf", ".px()", ".px(NaN)", ".fit(10)", ".unknown(5)", "Other.fit"] {
        assert_eq!(DimensionValue::parse_hks(bad), None, "must reject `{bad}`");
    }
    assert!(DimensionValue::px(f64::NAN).validate().is_err());
    assert!(DimensionValue::pct(f64::INFINITY).validate().is_err());

    // Constraints: size vs bounds vs position (RFC §3.3 & §3.5.2).
    let size_c = DimensionConstraints::size();
    assert_eq!(size_c.allowed_units(), DimensionUnit::ALL.to_vec());
    assert!(size_c.validate_value(DimensionValue::Fit).is_ok());
    assert!(size_c.validate_value(DimensionValue::Fill).is_ok());
    assert!(size_c.validate_value(DimensionValue::Pct(120.0)).is_ok());
    assert!(size_c.validate_value(DimensionValue::Px(-1.0)).is_err());

    let bounds_c = DimensionConstraints::bounds();
    assert_eq!(bounds_c.allowed_units(), DimensionUnit::NUMERIC_ONLY.to_vec());
    assert!(bounds_c.validate_value(DimensionValue::Fit).is_err());
    assert!(bounds_c.validate_value(DimensionValue::Fill).is_err());
    assert!(bounds_c.validate_value(DimensionValue::Px(0.0)).is_ok());
    assert!(bounds_c.validate_value(DimensionValue::Px(-10.0)).is_err());

    let pos_c = DimensionConstraints::position();
    assert_eq!(pos_c.allowed_units(), DimensionUnit::NUMERIC_ONLY.to_vec());
    assert!(pos_c.validate_value(DimensionValue::Fit).is_err());
    assert!(pos_c.validate_value(DimensionValue::Fill).is_err());
    assert!(pos_c.validate_value(DimensionValue::Px(-32.0)).is_ok());
    assert!(pos_c.validate_value(DimensionValue::Pct(-50.0)).is_ok());
}

#[test]
fn dimension_property_schema_literal_conditions_and_bundle_roundtrip() {
    use hiraku_schema::{DimensionConstraints, DimensionValue};

    // Bridge conversions between `PropertyLiteral::{Dimension, Number, Enum}` and `DimensionValue`.
    assert_eq!(PropertyLiteral::dim_fit().as_dimension(), Some(DimensionValue::Fit));
    assert_eq!(PropertyLiteral::dim_fill().as_dimension(), Some(DimensionValue::Fill));
    assert_eq!(PropertyLiteral::dim_px(320.0).as_dimension(), Some(DimensionValue::Px(320.0)));
    assert_eq!(PropertyLiteral::int(320).as_dimension(), Some(DimensionValue::Px(320.0)));
    assert_eq!(PropertyLiteral::float(12.5).as_dimension(), Some(DimensionValue::Px(12.5)));
    assert_eq!(
        PropertyLiteral::Enum {
            type_name: Some("Length".into()),
            variant: "pct".into(),
            payload: vec![PropertyLiteral::int(80)],
        }
        .as_dimension(),
        Some(DimensionValue::Pct(80.0))
    );
    assert_eq!(
        DimensionValue::vw(85.0).to_enum_literal().as_dimension(),
        Some(DimensionValue::Vw(85.0))
    );
    assert_eq!(PropertyLiteral::duration_ms(300.0).as_dimension(), None);

    // Condition evaluation (`VariantIs`, `Eq`, `Gt`) against `PropertyLiteral::Dimension`.
    let is_fit = ConditionExpr::VariantIs("../width".into(), "fit".into());
    let eq_px_320 = ConditionExpr::Eq("../width".into(), PropertyLiteral::dim_px(320.0));
    let gt_100 = ConditionExpr::gt_f64("../width", 100.0);

    let fit_env = |_: &RelativePropPath| ConditionValue::Known(PropertyLiteral::dim_fit());
    assert_eq!(eval_condition(&is_fit, &fit_env), TruthValue::True);
    assert_eq!(eval_condition(&eq_px_320, &fit_env), TruthValue::False);
    assert_eq!(eval_condition(&gt_100, &fit_env), TruthValue::False);

    let px_env = |_: &RelativePropPath| ConditionValue::Known(PropertyLiteral::dim_px(320.0));
    assert_eq!(eval_condition(&is_fit, &px_env), TruthValue::False);
    assert_eq!(eval_condition(&eq_px_320, &px_env), TruthValue::True);
    assert_eq!(eval_condition(&gt_100, &px_env), TruthValue::True);

    // Cross-literal equality (`Dimension(Px(320.0))` == `Int(320)`).
    let bare_int_env = |_: &RelativePropPath| ConditionValue::Known(PropertyLiteral::int(320));
    assert_eq!(eval_condition(&eq_px_320, &bare_int_env), TruthValue::True);

    // Full `PluginSchemaBundle` with dedicated `ValueDomain::Dimension` properties roundtrips
    // cleanly across JSON, HSON, and BHSON.
    let mut bundle = PluginSchemaBundle::new("hiraku.ui.layout05", "0.5.0");
    let mut width_prop = PropertySchema::dimension_size("width");
    width_prop.meta.label = "Width".into();
    width_prop.meta.suggested_value = Some(PropertyLiteral::dim_pct(80.0));
    width_prop.meta.quick_picks = vec![
        QuickPickSpec {
            label: "Fit".into(),
            value: PropertyLiteral::dim_fit(),
            badge: None,
        },
        QuickPickSpec {
            label: "Fill".into(),
            value: PropertyLiteral::dim_fill(),
            badge: None,
        },
    ];

    let mut pos_x_prop = PropertySchema::dimension_position("x");
    pos_x_prop.meta.suggested_value = Some(PropertyLiteral::dim_px(0.0));
    assert_eq!(pos_x_prop.domain, ValueDomain::Dimension);
    assert_eq!(
        pos_x_prop.subtype,
        PropertySubType::Dimension(DimensionConstraints::position())
    );

    let size_mod = FluentModifierSchema {
        method_name: "size".into(),
        receiver_type: "UiNode".into(),
        return_type: "UiNode".into(),
        label: "Size".into(),
        group: Some("Layout".into()),
        doc: Some("Sets explicit width and/or height.".into()),
        pinned: true,
        cardinality: FluentCardinality::Singleton,
        order: 10,
        is_terminal: false,
        is_statement_commit: false,
        preview: PreviewCapability::LiveOverride,
        visible_when: None,
        enabled_when: None,
        active_when: None,
        overloads: vec![InvocationVariantSchema {
            signature: SignatureKey::from("UiNode::size(LiveDim?,LiveDim?)"),
            params: vec![
                make_param(
                    0,
                    "width",
                    "width",
                    "Width",
                    "LiveDim?",
                    ValueDomain::Optional(Box::new(width_prop.clone())),
                    ParameterOmission::ImplicitNone,
                ),
                make_param(
                    1,
                    "height",
                    "height",
                    "Height",
                    "LiveDim?",
                    ValueDomain::Optional(Box::new(PropertySchema::dimension_size("height"))),
                    ParameterOmission::ImplicitNone,
                ),
            ],
            projections: vec![
                ProjectedProperty::new(ArgProjection::single(ParamId(0)), width_prop),
                ProjectedProperty::new(
                    ArgProjection::single(ParamId(1)),
                    PropertySchema::dimension_size("height"),
                ),
            ],
            return_type: "UiNode".into(),
            doc: None,
        }],
    };

    let box_inv = InvocationSchema {
        callable: CallableKey::global(ScriptDomain::Ui, "box"),
        display_name: "Box".into(),
        category: Some("Layout".into()),
        icon: Some("box".into()),
        doc: None,
        role: CallableRole::ContentBuilder,
        is_awaitable: false,
        is_statement_commit: false,
        preview: PreviewCapability::LiveOverride,
        overloads: vec![InvocationVariantSchema {
            signature: SignatureKey::from("box()"),
            params: vec![make_param(
                0,
                "x",
                "x",
                "X",
                "Dim",
                ValueDomain::Dimension,
                ParameterOmission::DefaultConst(PropertyLiteral::dim_px(0.0)),
            )],
            projections: vec![ProjectedProperty::new(
                ArgProjection::single(ParamId(0)),
                pos_x_prop,
            )],
            return_type: "UiNode".into(),
            doc: None,
        }],
        fluent_modifiers: vec![size_mod],
    };
    bundle.invocations.push(box_inv);
    bundle
        .validate_self_contained()
        .expect("dimension bundle must validate");

    let json = serde_json::to_string(&bundle).expect("json encode");
    assert_eq!(serde_json::from_str::<PluginSchemaBundle>(&json).unwrap(), bundle);

    let hson = bundle.to_hson_string().expect("hson encode");
    assert_eq!(PluginSchemaBundle::from_hson_str(&hson).unwrap(), bundle);

    let bhson = bundle.to_bhson_vec().expect("bhson encode");
    assert_eq!(PluginSchemaBundle::from_bhson_slice(&bhson).unwrap(), bundle);
}

#[test]
fn regression_p0_08_dimension_ordering_at_neg_2_pow_127() {
    let condition = ConditionExpr::lt_i64("../x", 0);
    let neg_2_127 = -2.0_f64.powi(127);
    let resolve =
        |_: &RelativePropPath| ConditionValue::Known(PropertyLiteral::dim_px(neg_2_127));
    assert_eq!(eval_condition(&condition, &resolve), TruthValue::True);

    let eq_min = NumericLiteral::Float(neg_2_127).partial_cmp_numeric(NumericLiteral::Int(i64::MIN));
    assert_eq!(eq_min, Some(std::cmp::Ordering::Less));
    let eq_gt = ConditionExpr::gt_i64("../x", i64::MIN);
    assert_eq!(eval_condition(&eq_gt, &resolve), TruthValue::False);
}

#[test]
fn regression_p1_15_dimension_formatting_roundtrips_extreme_and_precise_floats() {
    use hiraku_schema::DimensionValue;

    for v in [
        0.0000004,
        1.23456789,
        1e308,
        -1e308,
        f64::MAX,
        f64::MIN_POSITIVE,
        1.0 + 0.1 + 0.1,
    ] {
        let dim = DimensionValue::px(v);
        let text = dim.to_hks_canonical();
        assert!(!text.contains("inf") && !text.contains("NaN"), "bad format for {v}: {text}");
        assert_eq!(
            DimensionValue::parse_hks(&text),
            Some(dim),
            "roundtrip failed for {v} -> {text}"
        );
    }
}

#[test]
fn regression_p1_16_dimension_equality_exact_vs_large_integers() {
    let eq = ConditionExpr::Eq(
        "../width".into(),
        PropertyLiteral::int(9_007_199_254_740_993),
    );
    let lt = ConditionExpr::lt_i64("../width", 9_007_199_254_740_993);
    let resolve = |_: &RelativePropPath| {
        ConditionValue::Known(PropertyLiteral::dim_px(9_007_199_254_740_992.0))
    };
    assert_eq!(eval_condition(&eq, &resolve), TruthValue::False);
    assert_eq!(eval_condition(&lt, &resolve), TruthValue::True);

    // Lossy int cannot be converted via exact `as_dimension()`.
    assert_eq!(PropertyLiteral::int(9_007_199_254_740_993).as_dimension(), None);
    assert_eq!(
        PropertyLiteral::int(9_007_199_254_740_992).as_dimension(),
        Some(hiraku_schema::DimensionValue::px(9_007_199_254_740_992.0))
    );
}

#[test]
fn regression_p1_17_property_validation_enforces_dimension_constraints() {
    // Disallowed unit (`fit`) in bounds suggested_value.
    let mut bounds_prop = PropertySchema::dimension_bounds("minWidth");
    bounds_prop.meta.suggested_value = Some(PropertyLiteral::dim_fit());
    assert!(bounds_prop.validate().is_err());

    // Negative size in suggested_value.
    let mut size_prop = PropertySchema::dimension_size("width");
    size_prop.meta.suggested_value = Some(PropertyLiteral::dim_px(-10.0));
    assert!(size_prop.validate().is_err());

    // Disallowed unit in quick_picks.
    let mut qp_prop = PropertySchema::dimension_bounds("maxWidth");
    qp_prop.meta.quick_picks.push(QuickPickSpec {
        label: "Fill".into(),
        value: PropertyLiteral::dim_fill(),
        badge: None,
    });
    assert!(qp_prop.validate().is_err());

    // Disallowed unit in StructFieldSchema default_const.
    let bad_field = StructFieldSchema {
        name: "minWidth".into(),
        property: PropertySchema::dimension_bounds("minWidth"),
        required: false,
        default_const: Some(PropertyLiteral::dim_fit()),
    };
    assert!(bad_field.validate().is_err());

    // Negative position IS allowed.
    let mut pos_prop = PropertySchema::dimension_position("x");
    pos_prop.meta.suggested_value = Some(PropertyLiteral::dim_px(-24.0));
    assert!(pos_prop.validate().is_ok());
}

#[test]
fn regression_p2_07_dimension_parse_accepts_digit_separators() {
    use hiraku_schema::{
        DimensionEnumQualifier, DimensionPxSpelling, DimensionSpelling, DimensionValue,
    };

    assert_eq!(DimensionValue::parse_hks("1_024"), Some(DimensionValue::Px(1024.0)));
    assert_eq!(
        DimensionValue::parse_hks_with_spelling("Length.px(1_024)"),
        Some((
            DimensionValue::Px(1024.0),
            DimensionSpelling {
                px: DimensionPxSpelling::QualifiedPx,
                qualifier: DimensionEnumQualifier::TypeQualified,
            }
        ))
    );
    assert_eq!(
        DimensionValue::parse_hks(".pct(1_000.5_0)"),
        Some(DimensionValue::Pct(1000.5))
    );
    assert_eq!(DimensionValue::parse_hks("_100"), None);
    assert_eq!(DimensionValue::parse_hks("._5"), None);
    assert_eq!(DimensionValue::parse_hks("1e_"), None);
}

#[test]
fn regression_r2_p1_12_dimension_constraints_propagate_into_collections_unions_and_structs() {
    use hiraku_schema::{EnumVariantSchema, UnionMemberSchema};

    // Exact reproducer: List of dimension_bounds with `.fit` in suggested_value.
    let mut list_prop = PropertySchema::new(
        "bounds",
        ValueDomain::List {
            item: Box::new(PropertySchema::dimension_bounds("item")),
            min_len: None,
            max_len: None,
        },
    );
    list_prop.meta.suggested_value = Some(PropertyLiteral::List(vec![PropertyLiteral::dim_fit()]));
    assert!(list_prop.validate().is_err());

    // Valid numeric bounds element passes.
    list_prop.meta.suggested_value =
        Some(PropertyLiteral::List(vec![PropertyLiteral::dim_px(120.0)]));
    assert!(list_prop.validate().is_ok());

    // Disallowed `.fill` in List quick_picks is rejected.
    list_prop.meta.quick_picks.push(QuickPickSpec {
        label: "BadFill".into(),
        value: PropertyLiteral::List(vec![PropertyLiteral::dim_fill()]),
        badge: None,
    });
    assert!(list_prop.validate().is_err());
    list_prop.meta.quick_picks.clear();

    // Nested List<Optional<Dimension(bounds)>> allows Null and valid Px, rejects Fit.
    let mut opt_list = PropertySchema::new(
        "optBounds",
        ValueDomain::List {
            item: Box::new(PropertySchema::new(
                "optItem",
                ValueDomain::Optional(Box::new(PropertySchema::dimension_bounds("item"))),
            )),
            min_len: None,
            max_len: None,
        },
    );
    opt_list.meta.suggested_value = Some(PropertyLiteral::List(vec![
        PropertyLiteral::Null,
        PropertyLiteral::dim_fit(),
    ]));
    assert!(opt_list.validate().is_err());
    opt_list.meta.suggested_value = Some(PropertyLiteral::List(vec![
        PropertyLiteral::Null,
        PropertyLiteral::dim_px(24.0),
    ]));
    assert!(opt_list.validate().is_ok());

    // Map<_, Dimension(bounds)> rejects `.fit` and negative values in Record entries.
    let mut map_prop = PropertySchema::new(
        "namedBounds",
        ValueDomain::Map {
            key_subtype: PropertySubType::None,
            value: Box::new(PropertySchema::dimension_bounds("bound")),
        },
    );
    let mut bad_map = IndexMap::new();
    bad_map.insert("min".to_string(), PropertyLiteral::dim_fit());
    map_prop.meta.suggested_value = Some(PropertyLiteral::Record(bad_map));
    assert!(map_prop.validate().is_err());

    let mut good_map = IndexMap::new();
    good_map.insert("min".to_string(), PropertyLiteral::dim_pct(50.0));
    map_prop.meta.suggested_value = Some(PropertyLiteral::Record(good_map));
    assert!(map_prop.validate().is_ok());

    // StructFieldSchema default_const for a List<Dimension(bounds)> rejects `.fit`.
    let bad_list_field = StructFieldSchema {
        name: "sizes".into(),
        property: PropertySchema::new(
            "sizes",
            ValueDomain::List {
                item: Box::new(PropertySchema::dimension_bounds("item")),
                min_len: None,
                max_len: None,
            },
        ),
        required: false,
        default_const: Some(PropertyLiteral::List(vec![PropertyLiteral::dim_fit()])),
    };
    assert!(bad_list_field.validate().is_err());

    // Union { String | Dimension(bounds) } rejects `.fit`, accepts String and valid Dimension.
    let mut union_prop = PropertySchema::new(
        "rule",
        ValueDomain::Union {
            members: vec![
                UnionMemberSchema {
                    member_id: "token".into(),
                    label: "Token".into(),
                    schema: PropertySchema::new("token", ValueDomain::String),
                },
                UnionMemberSchema {
                    member_id: "bound".into(),
                    label: "Bound".into(),
                    schema: PropertySchema::dimension_bounds("bound"),
                },
            ],
        },
    );
    union_prop.meta.suggested_value = Some(PropertyLiteral::dim_fit());
    assert!(union_prop.validate().is_err());
    union_prop.meta.suggested_value = Some(PropertyLiteral::dim_px(64.0));
    assert!(union_prop.validate().is_ok());
    union_prop.meta.suggested_value = Some(PropertyLiteral::string("auto"));
    assert!(union_prop.validate().is_ok());

    // Context-aware PluginSchemaBundle validation resolves StructSchema & EnumSchema payloads
    // inside collection defaults, quick picks, and RecordExpand projections.
    let box_layout = StructSchema {
        id: StructSchemaRef::from("BoxLayout"),
        public_name: "BoxLayout".into(),
        domain: ScriptDomain::Ui,
        module: None,
        doc: None,
        semantics: RecordSemantics::Complete,
        empty_container_policy: EmptyContainerPolicy::Preserve,
        fields: vec![StructFieldSchema {
            name: "minWidth".into(),
            property: PropertySchema::dimension_bounds("minWidth"),
            required: false,
            default_const: Some(PropertyLiteral::dim_px(100.0)),
        }],
    };
    let rule_enum = EnumSchema {
        id: EnumSchemaRef::from("LayoutRule"),
        public_name: "LayoutRule".into(),
        domain: ScriptDomain::Ui,
        module: None,
        doc: None,
        variants: vec![EnumVariantSchema {
            name: "minBound".into(),
            label: "Min Bound".into(),
            doc: None,
            payload: vec![PropertySchema::dimension_bounds("min")],
        }],
    };

    let mut bad_record = IndexMap::new();
    bad_record.insert("minWidth".to_string(), PropertyLiteral::dim_fit());
    let mut good_record = IndexMap::new();
    good_record.insert("minWidth".to_string(), PropertyLiteral::dim_px(80.0));

    let make_bundle = |list_default: PropertyLiteral, enum_seed: PropertyLiteral| {
        let mut bundle = PluginSchemaBundle::new("test.r2_p1_12", "0.5.0");
        bundle.structs.insert(box_layout.id.clone(), box_layout.clone());
        bundle.enums.insert(rule_enum.id.clone(), rule_enum.clone());
        let mut rule_prop =
            PropertySchema::new("rule", ValueDomain::Enum(EnumSchemaRef::from("LayoutRule")));
        rule_prop.meta.suggested_value = Some(enum_seed);
        let holder = StructSchema {
            id: StructSchemaRef::from("LayoutHolder"),
            public_name: "LayoutHolder".into(),
            domain: ScriptDomain::Ui,
            module: None,
            doc: None,
            semantics: RecordSemantics::Complete,
            empty_container_policy: EmptyContainerPolicy::Preserve,
            fields: vec![
                StructFieldSchema {
                    name: "items".into(),
                    property: PropertySchema::new(
                        "items",
                        ValueDomain::List {
                            item: Box::new(PropertySchema::new(
                                "item",
                                ValueDomain::Struct(StructSchemaRef::from("BoxLayout")),
                            )),
                            min_len: None,
                            max_len: None,
                        },
                    ),
                    required: false,
                    default_const: Some(list_default),
                },
                StructFieldSchema {
                    name: "rule".into(),
                    property: rule_prop,
                    required: false,
                    default_const: None,
                },
            ],
        };
        bundle.structs.insert(holder.id.clone(), holder);
        bundle
    };

    let valid_enum_lit = PropertyLiteral::Enum {
        type_name: Some("LayoutRule".into()),
        variant: "minBound".into(),
        payload: vec![PropertyLiteral::dim_px(32.0)],
    };
    let invalid_enum_lit = PropertyLiteral::Enum {
        type_name: Some("LayoutRule".into()),
        variant: "minBound".into(),
        payload: vec![PropertyLiteral::dim_fit()],
    };

    assert!(
        make_bundle(
            PropertyLiteral::List(vec![PropertyLiteral::Record(bad_record.clone())]),
            valid_enum_lit.clone(),
        )
        .validate()
        .is_err()
    );
    assert!(
        make_bundle(
            PropertyLiteral::List(vec![PropertyLiteral::Record(good_record.clone())]),
            invalid_enum_lit,
        )
        .validate()
        .is_err()
    );
    assert!(
        make_bundle(
            PropertyLiteral::List(vec![PropertyLiteral::Record(good_record)]),
            valid_enum_lit,
        )
        .validate()
        .is_ok()
    );
}
