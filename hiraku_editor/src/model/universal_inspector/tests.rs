//! Comprehensive regression test suite for Layer 2 Universal Inspector (`PropertySession`,
//! `PropertyCursor`, `HksSourceBackend`, `HsonSourceBackend`, and `PreviewSink`), covering all
//! flagship vertical slices and invariants from Astra Review §4.7, §5.5, §7.1–7.7, §8, §9.2, §12, §13.

use std::sync::{Arc, Mutex};

use hiraku_schema::{
    ArgProjection, CallableKey, CallableRole, ColorEncoding, ConditionExpr, DurationSyntax,
    EmptyContainerPolicy, EnumSchema, EnumSchemaRef, EnumVariantSchema, ExpressionMode,
    FluentCardinality, FluentModifierSchema, InvocationSchema, InvocationVariantSchema,
    NumericContract, NumericLiteral, NumericPolicy, NumericRange, ParamDecl, ParamId, ParamNames,
    ParameterOmission, PluginSchemaBundle, PreviewCapability, ProjectedProperty, PropertyLiteral,
    PropertySchema, PropertySubType, PropertyUnit, RecordSemantics, ScalarKind, ScriptDomain,
    SignatureKey, StructFieldSchema, StructSchema, StructSchemaRef, TruthValue, UiMeta,
    ValueDomain,
};

use super::super::project::{EditorProject, MAX_DOCUMENT_UNDO_ENTRIES, ScriptDocument};
use super::*;

// ============================================================================
// Shared Test Schema Bundle & In-Memory Project Helpers
// ============================================================================

#[derive(Clone, Default)]
struct SharedPreviewRecorder {
    inner: Arc<Mutex<RecordingPreviewSink>>,
}

impl SharedPreviewRecorder {
    fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(RecordingPreviewSink::accept_all())),
        }
    }

    fn messages(&self) -> Vec<PreviewMessage> {
        self.inner.lock().unwrap().messages.clone()
    }
}

impl PreviewSink for SharedPreviewRecorder {
    fn supports(&self, capability: PreviewCapability) -> bool {
        self.inner.lock().unwrap().supports(capability)
    }

    fn push_preview(&mut self, message: PreviewMessage) {
        self.inner.lock().unwrap().push_preview(message);
    }

    fn clear_session(&mut self, session_id: SessionId) {
        self.inner.lock().unwrap().clear_session(session_id);
    }
}

fn make_param(
    idx: u16,
    label: &str,
    type_name: &str,
    domain: ValueDomain,
    omission: ParameterOmission,
) -> ParamDecl {
    ParamDecl {
        id: ParamId(idx),
        names: ParamNames::from_external(label, label),
        type_name: type_name.into(),
        domain,
        omission,
        expression_modes: vec![ExpressionMode::Immediate],
        is_trailing_callable: false,
    }
}

fn srgb_byte_color_schema(id: &str) -> PropertySchema {
    let mut prop = PropertySchema::new(id, ValueDomain::Color);
    prop.subtype = PropertySubType::ColorSrgb {
        alpha: true,
        encoding: ColorEncoding::Byte255,
    };
    prop.numeric = Some(NumericPolicy {
        authoring: NumericRange {
            soft_min: Some(0.0),
            soft_max: Some(255.0),
            hard_min: Some(0.0),
            hard_max: Some(255.0),
            step: 1.0,
            precision: Some(0),
            unit: PropertyUnit::None,
        },
        runtime_contract: Some(NumericContract::bounded(0.0, 255.0)),
    });
    prop.meta.allow_driver = true;
    prop.meta.expression_modes = vec![ExpressionMode::Immediate];
    prop.meta.preview = PreviewCapability::LiveOverride;
    prop
}

fn build_test_schema_bundle() -> PluginSchemaBundle {
    let mut bundle = PluginSchemaBundle::new("test.universal_inspector", "0.4.4");

    // 1. Enums: `Easing`, `BlendSpace`, `UiSizeSpec` (payload variants `.abs(w, h)` / `.rel(w, h)`).
    bundle.enums.insert(
        EnumSchemaRef::new("Story.Easing"),
        EnumSchema {
            id: EnumSchemaRef::new("Story.Easing"),
            public_name: "Easing".into(),
            domain: ScriptDomain::Story,
            module: None,
            doc: None,
            variants: vec![
                EnumVariantSchema::unit("linear", "Linear"),
                EnumVariantSchema::unit("quadOut", "Quad Out"),
                EnumVariantSchema::unit("cubicInOut", "Cubic In/Out"),
            ],
        },
    );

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

    bundle.enums.insert(
        EnumSchemaRef::new("Ui.UiSize"),
        EnumSchema {
            id: EnumSchemaRef::new("Ui.UiSize"),
            public_name: "UiSize".into(),
            domain: ScriptDomain::Ui,
            module: None,
            doc: None,
            variants: vec![
                EnumVariantSchema {
                    name: "abs".into(),
                    label: "Abs (px)".into(),
                    doc: None,
                    payload: vec![
                        PropertySchema::new("width", ValueDomain::Int),
                        PropertySchema::new("height", ValueDomain::Int),
                    ],
                },
                EnumVariantSchema {
                    name: "rel".into(),
                    label: "Rel".into(),
                    doc: None,
                    payload: vec![
                        PropertySchema::new("width", ValueDomain::Float),
                        PropertySchema::new("height", ValueDomain::Float),
                    ],
                },
            ],
        },
    );

    // 2. `char(name)` + fluent modifiers `.pose`, `.tint`, `.colorGrade`, `.time`, `.easing`, `.show`, `.hide`, `.await`.
    let tint_prop = srgb_byte_color_schema("tint");
    let mut brightness_prop = PropertySchema::new("brightness", ValueDomain::Float);
    brightness_prop.numeric = Some(NumericPolicy {
        authoring: NumericRange {
            soft_min: Some(-1.0),
            soft_max: Some(1.0),
            hard_min: Some(-1.0),
            hard_max: Some(1.0),
            step: 0.01,
            precision: Some(2),
            unit: PropertyUnit::None,
        },
        runtime_contract: Some(NumericContract::bounded(-1.0, 1.0)),
    });
    let mut contrast_prop = brightness_prop.clone();
    contrast_prop.id = "contrast".into();
    contrast_prop.meta.label = "Contrast".into();

    let mut time_prop = PropertySchema::new("time", ValueDomain::Float);
    time_prop.subtype = PropertySubType::DurationSec {
        literal_syntax: DurationSyntax::HksSuffixed,
    };
    time_prop.meta.allow_driver = true;
    time_prop.meta.expression_modes = vec![ExpressionMode::Immediate];

    let mut easing_prop =
        PropertySchema::new("easing", ValueDomain::Enum(EnumSchemaRef::new("Story.Easing")));
    easing_prop.meta.active_when = Some(ConditionExpr::gt_f64("../time", 0.0));

    let char_inv = InvocationSchema {
        callable: CallableKey::global(ScriptDomain::Story, "char"),
        display_name: "Character".into(),
        category: Some("Character".into()),
        icon: None,
        doc: None,
        role: CallableRole::Ordinary,
        is_awaitable: true,
        is_statement_commit: true,
        preview: PreviewCapability::LiveOverride,
        overloads: vec![InvocationVariantSchema {
            signature: SignatureKey::new("char(String)->ActorBuilder"),
            params: vec![make_param(
                0,
                "name",
                "String",
                ValueDomain::String,
                ParameterOmission::Required,
            )],
            projections: vec![ProjectedProperty::new(
                ArgProjection::single(ParamId(0)),
                PropertySchema::new("name", ValueDomain::String),
            )],
            return_type: "ActorBuilder".into(),
            doc: None,
        }],
        fluent_modifiers: vec![
            FluentModifierSchema {
                method_name: "pose".into(),
                receiver_type: "ActorBuilder".into(),
                return_type: "ActorBuilder".into(),
                label: "Poses".into(),
                group: Some("Character".into()),
                doc: None,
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
                    signature: SignatureKey::new("ActorBuilder::pose(String)"),
                    params: vec![make_param(
                        0,
                        "value",
                        "String",
                        ValueDomain::String,
                        ParameterOmission::Required,
                    )],
                    projections: vec![ProjectedProperty::new(
                        ArgProjection::single(ParamId(0)),
                        PropertySchema::new("value", ValueDomain::String),
                    )],
                    return_type: "ActorBuilder".into(),
                    doc: None,
                }],
            },
            FluentModifierSchema {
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
                preview: PreviewCapability::LiveOverride,
                visible_when: None,
                enabled_when: None,
                active_when: None,
                overloads: vec![InvocationVariantSchema {
                    signature: SignatureKey::new("ActorBuilder::tint(Int,Int,Int,Int)"),
                    params: vec![
                        make_param(0, "red", "Int", ValueDomain::Int, ParameterOmission::Required),
                        make_param(
                            1,
                            "green",
                            "Int",
                            ValueDomain::Int,
                            ParameterOmission::Required,
                        ),
                        make_param(
                            2,
                            "blue",
                            "Int",
                            ValueDomain::Int,
                            ParameterOmission::Required,
                        ),
                        make_param(
                            3,
                            "alpha",
                            "Int",
                            ValueDomain::Int,
                            ParameterOmission::Required,
                        ),
                    ],
                    projections: vec![ProjectedProperty::new(
                        ArgProjection::composite_slice(
                            ParamId(0),
                            [("R", 255.0), ("G", 255.0), ("B", 255.0), ("A", 255.0)],
                        ),
                        tint_prop.clone(),
                    )],
                    return_type: "ActorBuilder".into(),
                    doc: None,
                }],
            },
            FluentModifierSchema {
                method_name: "colorGrade".into(),
                receiver_type: "ActorBuilder".into(),
                return_type: "ActorBuilder".into(),
                label: "Color Grade".into(),
                group: Some("Appearance".into()),
                doc: None,
                pinned: false,
                cardinality: FluentCardinality::Singleton,
                order: 46,
                is_terminal: false,
                is_statement_commit: false,
                preview: PreviewCapability::LiveOverride,
                visible_when: None,
                enabled_when: None,
                active_when: None,
                overloads: vec![InvocationVariantSchema {
                    signature: SignatureKey::new(
                        "ActorBuilder::colorGrade(Int,Int,Int,Int,Float=0.0,Float=0.0)",
                    ),
                    params: vec![
                        make_param(0, "red", "Int", ValueDomain::Int, ParameterOmission::Required),
                        make_param(
                            1,
                            "green",
                            "Int",
                            ValueDomain::Int,
                            ParameterOmission::Required,
                        ),
                        make_param(
                            2,
                            "blue",
                            "Int",
                            ValueDomain::Int,
                            ParameterOmission::Required,
                        ),
                        make_param(
                            3,
                            "alpha",
                            "Int",
                            ValueDomain::Int,
                            ParameterOmission::Required,
                        ),
                        make_param(
                            4,
                            "brightness",
                            "Float",
                            ValueDomain::Float,
                            ParameterOmission::DefaultConst(PropertyLiteral::float(0.0)),
                        ),
                        make_param(
                            5,
                            "contrast",
                            "Float",
                            ValueDomain::Float,
                            ParameterOmission::DefaultConst(PropertyLiteral::float(0.0)),
                        ),
                    ],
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
                            brightness_prop,
                        ),
                        ProjectedProperty::new(ArgProjection::single(ParamId(5)), contrast_prop),
                    ],
                    return_type: "ActorBuilder".into(),
                    doc: None,
                }],
            },
            FluentModifierSchema {
                method_name: "time".into(),
                receiver_type: "ActorBuilder".into(),
                return_type: "ActorBuilder".into(),
                label: "Time".into(),
                group: Some("Timing".into()),
                doc: None,
                pinned: false,
                cardinality: FluentCardinality::Singleton,
                order: 60,
                is_terminal: false,
                is_statement_commit: false,
                preview: PreviewCapability::None,
                visible_when: None,
                enabled_when: None,
                active_when: None,
                overloads: vec![InvocationVariantSchema {
                    signature: SignatureKey::new("ActorBuilder::time(Duration)"),
                    params: vec![make_param(
                        0,
                        "duration",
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
            },
            FluentModifierSchema {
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
                preview: PreviewCapability::None,
                visible_when: None,
                enabled_when: None,
                active_when: Some(ConditionExpr::gt_f64("../time", 0.0)),
                overloads: vec![InvocationVariantSchema {
                    signature: SignatureKey::new("ActorBuilder::easing(Easing)"),
                    params: vec![make_param(
                        0,
                        "value",
                        "Easing",
                        ValueDomain::Enum(EnumSchemaRef::new("Story.Easing")),
                        ParameterOmission::Required,
                    )],
                    projections: vec![ProjectedProperty::new(
                        ArgProjection::single(ParamId(0)),
                        easing_prop,
                    )],
                    return_type: "ActorBuilder".into(),
                    doc: None,
                }],
            },
            FluentModifierSchema {
                method_name: "show".into(),
                receiver_type: "ActorBuilder".into(),
                return_type: "ActorBuilder".into(),
                label: "Show".into(),
                group: Some("Visibility".into()),
                doc: None,
                pinned: false,
                cardinality: FluentCardinality::ExclusiveGroup("visibility".into()),
                order: 80,
                is_terminal: false,
                is_statement_commit: false,
                preview: PreviewCapability::None,
                visible_when: None,
                enabled_when: None,
                active_when: None,
                overloads: vec![InvocationVariantSchema {
                    signature: SignatureKey::new("ActorBuilder::show()"),
                    params: Vec::new(),
                    projections: Vec::new(),
                    return_type: "ActorBuilder".into(),
                    doc: None,
                }],
            },
            FluentModifierSchema {
                method_name: "hide".into(),
                receiver_type: "ActorBuilder".into(),
                return_type: "ActorBuilder".into(),
                label: "Hide".into(),
                group: Some("Visibility".into()),
                doc: None,
                pinned: false,
                cardinality: FluentCardinality::ExclusiveGroup("visibility".into()),
                order: 81,
                is_terminal: false,
                is_statement_commit: false,
                preview: PreviewCapability::None,
                visible_when: None,
                enabled_when: None,
                active_when: None,
                overloads: vec![InvocationVariantSchema {
                    signature: SignatureKey::new("ActorBuilder::hide()"),
                    params: Vec::new(),
                    projections: Vec::new(),
                    return_type: "ActorBuilder".into(),
                    doc: None,
                }],
            },
            FluentModifierSchema {
                method_name: "await".into(),
                receiver_type: "ActorBuilder".into(),
                return_type: "Unit".into(),
                label: "Await".into(),
                group: None,
                doc: None,
                pinned: false,
                cardinality: FluentCardinality::Singleton,
                order: 1000,
                is_terminal: true,
                is_statement_commit: true,
                preview: PreviewCapability::None,
                visible_when: None,
                enabled_when: None,
                active_when: None,
                overloads: vec![InvocationVariantSchema {
                    signature: SignatureKey::new("ActorBuilder::await()"),
                    params: Vec::new(),
                    projections: Vec::new(),
                    return_type: "Unit".into(),
                    doc: None,
                }],
            },
        ],
    };
    bundle.invocations.push(char_inv);

    // 3. `story.withInput(patch) { ... }` (`InputPatch` `SparseMerge`, `InputPermissions` `ReplaceWithDefaults` + `Preserve`,
    //    plus `hints` `SparseMerge` + `PruneIfEquivalentToAbsent` to test both policies side-by-side!).
    bundle.structs.insert(
        StructSchemaRef::new("Story.InputPermissions"),
        StructSchema {
            id: StructSchemaRef::new("Story.InputPermissions"),
            public_name: "InputPermissions".into(),
            domain: ScriptDomain::Story,
            module: Some("story".into()),
            doc: None,
            semantics: RecordSemantics::ReplaceWithDefaults,
            empty_container_policy: EmptyContainerPolicy::Preserve,
            fields: vec![
                StructFieldSchema {
                    name: "advance".into(),
                    property: PropertySchema::new("advance", ValueDomain::Bool),
                    required: false,
                    default_const: Some(PropertyLiteral::bool(true)),
                },
                StructFieldSchema {
                    name: "pause".into(),
                    property: PropertySchema::new("pause", ValueDomain::Bool),
                    required: false,
                    default_const: Some(PropertyLiteral::bool(true)),
                },
                StructFieldSchema {
                    name: "skipMovie".into(),
                    property: PropertySchema::new("skipMovie", ValueDomain::Bool),
                    required: false,
                    default_const: Some(PropertyLiteral::bool(true)),
                },
            ],
        },
    );

    bundle.structs.insert(
        StructSchemaRef::new("Story.InputHints"),
        StructSchema {
            id: StructSchemaRef::new("Story.InputHints"),
            public_name: "InputHints".into(),
            domain: ScriptDomain::Story,
            module: Some("story".into()),
            doc: None,
            semantics: RecordSemantics::SparseMerge,
            empty_container_policy: EmptyContainerPolicy::PruneIfEquivalentToAbsent,
            fields: vec![StructFieldSchema {
                name: "showPrompt".into(),
                property: PropertySchema::new("showPrompt", ValueDomain::Bool),
                required: false,
                default_const: None,
            }],
        },
    );

    let mut enabled_field_prop = PropertySchema::new("enabled", ValueDomain::Bool);
    enabled_field_prop.meta.allow_driver = true;
    enabled_field_prop.meta.expression_modes = vec![ExpressionMode::Immediate];

    let mut permissions_field_prop = PropertySchema::new(
        "permissions",
        ValueDomain::Struct(StructSchemaRef::new("Story.InputPermissions")),
    );
    permissions_field_prop.empty_container_policy = EmptyContainerPolicy::Preserve;

    let mut hints_field_prop = PropertySchema::new(
        "hints",
        ValueDomain::Struct(StructSchemaRef::new("Story.InputHints")),
    );
    hints_field_prop.empty_container_policy = EmptyContainerPolicy::PruneIfEquivalentToAbsent;

    bundle.structs.insert(
        StructSchemaRef::new("Story.InputPatch"),
        StructSchema {
            id: StructSchemaRef::new("Story.InputPatch"),
            public_name: "InputPatch".into(),
            domain: ScriptDomain::Story,
            module: Some("story".into()),
            doc: None,
            semantics: RecordSemantics::SparseMerge,
            empty_container_policy: EmptyContainerPolicy::Preserve,
            fields: vec![
                StructFieldSchema {
                    name: "enabled".into(),
                    property: enabled_field_prop,
                    required: false,
                    default_const: None,
                },
                StructFieldSchema {
                    name: "permissions".into(),
                    property: permissions_field_prop,
                    required: false,
                    default_const: None,
                },
                StructFieldSchema {
                    name: "hints".into(),
                    property: hints_field_prop,
                    required: false,
                    default_const: None,
                },
            ],
        },
    );

    let mut body_param = make_param(
        1,
        "body",
        "() -> Unit",
        ValueDomain::String,
        ParameterOmission::Required,
    );
    body_param.is_trailing_callable = true;

    bundle.invocations.push(InvocationSchema {
        callable: CallableKey::namespaced(ScriptDomain::Story, "story", "withInput"),
        display_name: "With Input".into(),
        category: Some("Story".into()),
        icon: None,
        doc: None,
        role: CallableRole::TrailingBody,
        is_awaitable: false,
        is_statement_commit: true,
        preview: PreviewCapability::None,
        overloads: vec![InvocationVariantSchema {
            signature: SignatureKey::new("story.withInput(InputPatch,()->Unit)"),
            params: vec![
                make_param(
                    0,
                    "patch",
                    "InputPatch",
                    ValueDomain::Struct(StructSchemaRef::new("Story.InputPatch")),
                    ParameterOmission::Required,
                ),
                body_param,
            ],
            projections: vec![ProjectedProperty::new(
                ArgProjection::record_expand(ParamId(0), "Story.InputPatch"),
                PropertySchema::new(
                    "patch",
                    ValueDomain::Struct(StructSchemaRef::new("Story.InputPatch")),
                ),
            )],
            return_type: "Unit".into(),
            doc: None,
        }],
        fluent_modifiers: Vec::new(),
    });

    // 4. `foo(a: Int, b: Int = 3, c: Int = 4)` for Astra §4.7 structural argument revert & insertion!
    bundle.invocations.push(InvocationSchema {
        callable: CallableKey::global(ScriptDomain::Story, "foo"),
        display_name: "Foo".into(),
        category: None,
        icon: None,
        doc: None,
        role: CallableRole::Ordinary,
        is_awaitable: false,
        is_statement_commit: true,
        preview: PreviewCapability::None,
        overloads: vec![InvocationVariantSchema {
            signature: SignatureKey::new("foo(a:Int,b:Int=3,c:Int=4)"),
            params: vec![
                make_param(0, "a", "Int", ValueDomain::Int, ParameterOmission::Required),
                make_param(
                    1,
                    "b",
                    "Int",
                    ValueDomain::Int,
                    ParameterOmission::DefaultConst(PropertyLiteral::int(3)),
                ),
                make_param(
                    2,
                    "c",
                    "Int",
                    ValueDomain::Int,
                    ParameterOmission::DefaultConst(PropertyLiteral::int(4)),
                ),
            ],
            projections: vec![
                ProjectedProperty::new(
                    ArgProjection::single(ParamId(0)),
                    PropertySchema::new("a", ValueDomain::Int),
                ),
                ProjectedProperty::new(
                    ArgProjection::single(ParamId(1)),
                    PropertySchema::new("b", ValueDomain::Int),
                ),
                ProjectedProperty::new(
                    ArgProjection::single(ParamId(2)),
                    PropertySchema::new("c", ValueDomain::Int),
                ),
            ],
            return_type: "Unit".into(),
            doc: None,
        }],
        fluent_modifiers: Vec::new(),
    });

    // 5. UI `button(id) { content }.size(...).at(...)` (Astra §9.2 post-block fluent chain!).
    let mut ui_content = make_param(
        1,
        "content",
        "() -> UiNode",
        ValueDomain::String,
        ParameterOmission::Required,
    );
    ui_content.is_trailing_callable = true;

    let mut ui_size_prop =
        PropertySchema::new("size", ValueDomain::Enum(EnumSchemaRef::new("Ui.UiSize")));
    ui_size_prop.meta.allow_driver = true;
    ui_size_prop.meta.expression_modes = vec![
        ExpressionMode::Immediate,
        ExpressionMode::ReactiveGetter,
    ];

    let mut ui_at_prop =
        PropertySchema::new("at", ValueDomain::Enum(EnumSchemaRef::new("Ui.UiSize")));
    ui_at_prop.meta.allow_driver = true;
    ui_at_prop.meta.expression_modes = vec![
        ExpressionMode::Immediate,
        ExpressionMode::ReactiveGetter,
    ];

    let mut size_param = make_param(
        0,
        "spec",
        "UiSize",
        ValueDomain::Enum(EnumSchemaRef::new("Ui.UiSize")),
        ParameterOmission::Required,
    );
    size_param.expression_modes = vec![
        ExpressionMode::Immediate,
        ExpressionMode::ReactiveGetter,
    ];

    bundle.invocations.push(InvocationSchema {
        callable: CallableKey::global(ScriptDomain::Ui, "button"),
        display_name: "Button".into(),
        category: Some("Controls".into()),
        icon: None,
        doc: None,
        role: CallableRole::ContentBuilder,
        is_awaitable: false,
        is_statement_commit: false,
        preview: PreviewCapability::LocalOnly,
        overloads: vec![InvocationVariantSchema {
            signature: SignatureKey::new("button(Int,()->UiNode)->UiNode"),
            params: vec![
                make_param(0, "id", "Int", ValueDomain::Int, ParameterOmission::Required),
                ui_content,
            ],
            projections: vec![ProjectedProperty::new(
                ArgProjection::single(ParamId(0)),
                PropertySchema::new("id", ValueDomain::Int),
            )],
            return_type: "UiNode".into(),
            doc: None,
        }],
        fluent_modifiers: vec![
            FluentModifierSchema {
                method_name: "size".into(),
                receiver_type: "UiNode".into(),
                return_type: "UiNode".into(),
                label: "Size".into(),
                group: Some("Layout".into()),
                doc: None,
                pinned: true,
                cardinality: FluentCardinality::Singleton,
                order: 10,
                is_terminal: false,
                is_statement_commit: false,
                preview: PreviewCapability::LocalOnly,
                visible_when: None,
                enabled_when: None,
                active_when: None,
                overloads: vec![InvocationVariantSchema {
                    signature: SignatureKey::new("UiNode::size(UiSize)->UiNode"),
                    params: vec![size_param.clone()],
                    projections: vec![ProjectedProperty::new(
                        ArgProjection::single(ParamId(0)),
                        ui_size_prop,
                    )],
                    return_type: "UiNode".into(),
                    doc: None,
                }],
            },
            FluentModifierSchema {
                method_name: "at".into(),
                receiver_type: "UiNode".into(),
                return_type: "UiNode".into(),
                label: "Position".into(),
                group: Some("Layout".into()),
                doc: None,
                pinned: true,
                cardinality: FluentCardinality::Singleton,
                order: 20,
                is_terminal: false,
                is_statement_commit: false,
                preview: PreviewCapability::LocalOnly,
                visible_when: None,
                enabled_when: None,
                active_when: None,
                overloads: vec![InvocationVariantSchema {
                    signature: SignatureKey::new("UiNode::at(UiSize)->UiNode"),
                    params: vec![size_param],
                    projections: vec![ProjectedProperty::new(
                        ArgProjection::single(ParamId(0)),
                        ui_at_prop,
                    )],
                    return_type: "UiNode".into(),
                    doc: None,
                }],
            },
        ],
    });

    // 6. Data `settings.hson` (`ProjectSettings` + `RenderingSettings`).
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
    canvas_prop.meta = UiMeta {
        label: "Canvas Size".into(),
        preview: PreviewCapability::LocalOnly,
        ..UiMeta::default()
    };

    let blend_prop = PropertySchema::new(
        "blendSpace",
        ValueDomain::Enum(EnumSchemaRef::new("Data.BlendSpace")),
    );

    let mut rendering_field_prop = PropertySchema::new(
        "rendering",
        ValueDomain::Struct(StructSchemaRef::new("Data.RenderingSettings")),
    );
    rendering_field_prop.empty_container_policy = EmptyContainerPolicy::PruneIfEquivalentToAbsent;

    bundle.structs.insert(
        StructSchemaRef::new("Data.ProjectSettings"),
        StructSchema {
            id: StructSchemaRef::new("Data.ProjectSettings"),
            public_name: "ProjectSettings".into(),
            domain: ScriptDomain::Data,
            module: None,
            doc: None,
            semantics: RecordSemantics::Complete,
            empty_container_policy: EmptyContainerPolicy::Preserve,
            fields: vec![
                StructFieldSchema {
                    name: "name".into(),
                    property: PropertySchema::new("name", ValueDomain::String),
                    required: false,
                    default_const: None,
                },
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
                    property: blend_prop,
                    required: false,
                    default_const: Some(PropertyLiteral::unit_enum("linear")),
                },
                StructFieldSchema {
                    name: "rendering".into(),
                    property: rendering_field_prop,
                    required: false,
                    default_const: None,
                },
            ],
        },
    );

    bundle
        .validate_self_contained()
        .expect("test PluginSchemaBundle must pass self-contained validation");
    bundle
}

fn new_in_memory_project(hks_files: &[(&str, &str)], hson_files: &[(&str, &str)]) -> EditorProject {
    let mut project = EditorProject::load_embedded_demo();
    project.documents.clear();
    project.hson_documents.clear();
    project.open_tabs.clear();
    project.active_tab = None;
    for &(path, src) in hks_files {
        project.documents.insert(
            path.to_owned(),
            ScriptDocument::from_source_lazy(path.to_owned(), src.to_owned(), false),
        );
        if project.active_tab.is_none() {
            project.open_tabs.push(path.to_owned());
            project.active_tab = Some(path.to_owned());
        }
    }
    for &(path, src) in hson_files {
        project
            .sync_hson_working_copy(path, src)
            .expect("sync hson working copy");
    }
    project
}

#[test]
fn large_64bit_integer_literals_round_trip_without_f64_precision_loss() {
    let bundle = build_test_schema_bundle();
    let foo_key = CallableKey::global(ScriptDomain::Story, "foo");
    let a_schema = PropertySchema::new("a", ValueDomain::Int);
    let exact_big: i64 = 9_007_199_254_740_993; // 2^53 + 1 (unrepresentable in IEEE-754 f64)

    let mut project = new_in_memory_project(
        &[("scripts/big.hks", "foo(9007199254740993)\n")],
        &[("data.hson", ".{\n    seed: 9007199254740993,\n}\n")],
    );
    let mut session = PropertySession::new().with_schema_bundles(vec![bundle]);

    let hks_addr = PropertyAddress::new(
        "scripts/big.hks",
        TargetId::hks_invocation(foo_key, 0.."foo(9007199254740993)".len()),
        PropertyPath::root_prop("a"),
    );
    let hks_snap = session.read(&project, &hks_addr, &a_schema);
    assert_eq!(
        hks_snap.value.as_literal(),
        Some(&PropertyLiteral::int(exact_big))
    );
    session
        .commit(
            &mut project,
            &hks_addr,
            &a_schema,
            LeafWrite::SetLiteral(PropertyLiteral::int(exact_big + 2)),
            None,
            None,
        )
        .expect("commit exact 64-bit integer in HKS");
    assert_eq!(
        project.documents["scripts/big.hks"].source,
        "foo(9007199254740995)\n"
    );

    let hson_addr = PropertyAddress::new(
        "data.hson",
        TargetId::hson_root("Data.ProjectSettings"),
        PropertyPath::field("seed"),
    );
    let seed_schema = PropertySchema::new("seed", ValueDomain::Int);
    let hson_snap = session.read(&project, &hson_addr, &seed_schema);
    assert_eq!(
        hson_snap.value.as_literal(),
        Some(&PropertyLiteral::int(exact_big))
    );
    session
        .commit(
            &mut project,
            &hson_addr,
            &seed_schema,
            LeafWrite::SetLiteral(PropertyLiteral::int(exact_big + 4)),
            None,
            None,
        )
        .expect("commit exact 64-bit integer in HSON");
    assert_eq!(
        project.read_hson_text("data.hson").unwrap(),
        ".{\n    seed: 9007199254740997,\n}\n"
    );
}

// ============================================================================
// 1. Flagship Vertical Slice 1: `.tint(...)` & `.colorGrade(...)` Channel Masking
// ============================================================================

#[test]
fn vertical_slice_1_tint_and_color_grade_backend_channel_mask_protects_drivers() {
    let bundle = build_test_schema_bundle();
    let tint_schema = srgb_byte_color_schema("tint");
    let char_key = CallableKey::global(ScriptDomain::Story, "char");

    // --- Case A: `.tint(255, 128, 64, fadeAlpha)` across Drag, QuickPick, Hex Paste & Revert ---
    let initial = "char(\"akari\").pose(\"smile\").tint(255, 128, 64, fadeAlpha).time(300ms).await()\n";
    let mut project = new_in_memory_project(&[("scripts/ch01.hks", initial)], &[]);
    let mut session = PropertySession::new().with_schema_bundles(vec![bundle.clone()]);

    let tint_addr = PropertyAddress::new(
        "scripts/ch01.hks",
        TargetId::hks_invocation(char_key.clone(), 0..initial.trim_end().len()),
        PropertyPath::modifier("tint"),
    );

    let snap = session.read(&project, &tint_addr, &tint_schema);
    assert_eq!(snap.presence, Presence::Explicit);
    assert!(snap.is_overridden());
    assert_eq!(
        snap.locked_rgba_channels(),
        [None, None, None, Some("fadeAlpha".to_owned())]
    );
    assert_eq!(snap.capabilities.writable_channels, ChannelMask::RGB);
    assert_eq!(
        snap.override_state,
        OverrideState::ExplicitOverride {
            revert: RevertSemantics::RemoveFluentModifier {
                method: "tint".into()
            }
        }
    );

    // Even when a caller requests `ChannelMask::RGBA`, backend clamps to `RGB` and leaves `fadeAlpha` untouched!
    let report = session
        .commit(
            &mut project,
            &tint_addr,
            &tint_schema,
            LeafWrite::SetChannels(ChannelEdit::rgba_bytes(
                [64, 192, 255, 12],
                ChannelMask::RGBA,
            )),
            snap.anchor.as_ref(),
            None,
        )
        .expect("color drag commit");
    assert_eq!(report.effective_channel_mask, Some(ChannelMask::RGB));
    assert_eq!(
        project.documents["scripts/ch01.hks"].source,
        "char(\"akari\").pose(\"smile\").tint(64, 192, 255, fadeAlpha).time(300ms).await()\n"
    );

    // QuickPick (`SetLiteral(Vector)`) ALSO enforces the per-channel driver lock!
    session
        .commit(
            &mut project,
            &tint_addr,
            &tint_schema,
            LeafWrite::SetLiteral(PropertyLiteral::Vector(vec![
                NumericLiteral::Int(255),
                NumericLiteral::Int(0),
                NumericLiteral::Int(128),
                NumericLiteral::Int(0),
            ])),
            None,
            None,
        )
        .expect("quick pick commit");
    assert_eq!(
        project.documents["scripts/ch01.hks"].source,
        "char(\"akari\").pose(\"smile\").tint(255, 0, 128, fadeAlpha).time(300ms).await()\n"
    );

    // Hex Paste (`SetLiteral(String("#10203040"))`) ALSO enforces the per-channel driver lock!
    session
        .commit(
            &mut project,
            &tint_addr,
            &tint_schema,
            LeafWrite::SetLiteral(PropertyLiteral::string("#10203040")),
            None,
            None,
        )
        .expect("hex paste commit");
    assert_eq!(
        project.documents["scripts/ch01.hks"].source,
        "char(\"akari\").pose(\"smile\").tint(16, 32, 48, fadeAlpha).time(300ms).await()\n"
    );

    // Clicking `Revert` (`↺`) surgically removes `.tint(...)`!
    session
        .revert_to_default(&mut project, &tint_addr, &tint_schema, None, None)
        .expect("revert .tint");
    assert_eq!(
        project.documents["scripts/ch01.hks"].source,
        "char(\"akari\").pose(\"smile\").time(300ms).await()\n"
    );

    // --- Case B: Call expression driver `.tint(255, 128, 64, calcAlpha())` AND `.tint(r, 128, b, a)` ---
    let multi_src = concat!(
        "char(\"akari\").tint(255, 128, 64, /* keep */ calcAlpha())\n",
        "char(\"mio\").tint(r, 128, b, a)\n",
        "char(\"rin\").colorGrade(255, 128, 64, 200, /* grade */ -0.2, 0.5)\n",
    );
    let line1_start = 0;
    let line2_start = multi_src.find("char(\"mio\")").unwrap();
    let line3_start = multi_src.find("char(\"rin\")").unwrap();
    let mut proj2 = new_in_memory_project(&[("scripts/ch02.hks", multi_src)], &[]);

    let addr_calc = PropertyAddress::new(
        "scripts/ch02.hks",
        TargetId::hks_invocation(char_key.clone(), line1_start..line2_start - 1),
        PropertyPath::modifier("tint"),
    );
    let addr_only_g = PropertyAddress::new(
        "scripts/ch02.hks",
        TargetId::hks_invocation(char_key.clone(), line2_start..line3_start - 1),
        PropertyPath::modifier("tint"),
    );
    let addr_grade_tint = PropertyAddress::new(
        "scripts/ch02.hks",
        TargetId::hks_invocation(char_key, line3_start..multi_src.trim_end().len()),
        PropertyPath::new(vec![
            PathSegment::Modifier("colorGrade".into()),
            PathSegment::RootProp("tint".into()),
        ]),
    );

    let snap_only_g = session.read(&proj2, &addr_only_g, &tint_schema);
    assert_eq!(snap_only_g.capabilities.writable_channels, ChannelMask::G);
    assert_eq!(
        snap_only_g.locked_rgba_channels(),
        [
            Some("r".into()),
            None,
            Some("b".into()),
            Some("a".into())
        ]
    );

    let rep_calc = session
        .commit(
            &mut proj2,
            &addr_calc,
            &tint_schema,
            LeafWrite::SetChannels(ChannelEdit::rgba_bytes([10, 20, 30, 40], ChannelMask::RGBA)),
            None,
            None,
        )
        .expect("calcAlpha commit");
    assert_eq!(rep_calc.effective_channel_mask, Some(ChannelMask::RGB));

    // Recompute line offsets after line 1 shrank by 3 bytes (`255, 128, 64` -> `10, 20, 30`).
    let updated_src = proj2.documents["scripts/ch02.hks"].source.clone();
    let l2 = updated_src.find("char(\"mio\")").unwrap();
    let l3 = updated_src.find("char(\"rin\")").unwrap();
    let addr_only_g = PropertyAddress::new(
        "scripts/ch02.hks",
        TargetId::hks_invocation(CallableKey::global(ScriptDomain::Story, "char"), l2..l3 - 1),
        PropertyPath::modifier("tint"),
    );
    let rep_g = session
        .commit(
            &mut proj2,
            &addr_only_g,
            &tint_schema,
            LeafWrite::SetLiteral(PropertyLiteral::string("#FF40AA80")),
            None,
            None,
        )
        .expect("only green writable commit");
    assert_eq!(rep_g.effective_channel_mask, Some(ChannelMask::G));

    let updated_src = proj2.documents["scripts/ch02.hks"].source.clone();
    let l3 = updated_src.find("char(\"rin\")").unwrap();
    let addr_grade_tint = PropertyAddress::new(
        "scripts/ch02.hks",
        TargetId::hks_invocation(
            CallableKey::global(ScriptDomain::Story, "char"),
            l3..updated_src.trim_end().len(),
        ),
        addr_grade_tint.path,
    );
    session
        .commit(
            &mut proj2,
            &addr_grade_tint,
            &tint_schema,
            LeafWrite::SetChannels(ChannelEdit::rgba_bytes(
                [100, 150, 200, 250],
                ChannelMask::RGBA,
            )),
            None,
            None,
        )
        .expect("colorGrade tint commit");

    assert_eq!(
        proj2.documents["scripts/ch02.hks"].source,
        concat!(
            "char(\"akari\").tint(10, 20, 30, /* keep */ calcAlpha())\n",
            "char(\"mio\").tint(r, 64, b, a)\n",
            "char(\"rin\").colorGrade(100, 150, 200, 250, /* grade */ -0.2, 0.5)\n",
        )
    );
}

// ============================================================================
// 2. Flagship Vertical Slice 2: `story.withInput(.{ ... })` & `EmptyContainerPolicy`
// ============================================================================

#[test]
fn vertical_slice_2_with_input_partial_record_preserve_vs_prune_and_required_root_record() {
    let bundle = build_test_schema_bundle();
    let initial = concat!(
        "story.withInput(.{\n",
        "    // 过场演出期间由剧情状态变量动态控制总开关\n",
        "    enabled: !isCutscene,\n",
        "    permissions: .{ advance: false },\n",
        "    hints: .{ showPrompt: false }\n",
        "}) {\n",
        "    \"akari\": \"请稍等一下……\"\n",
        "}\n",
    );
    let mut project = new_in_memory_project(&[("scripts/input.hks", initial)], &[]);
    let mut session = PropertySession::new().with_schema_bundles(vec![bundle]);

    let with_input_key = CallableKey::namespaced(ScriptDomain::Story, "story", "withInput");
    let target = TargetId::hks_invocation(with_input_key, 0..initial.trim_end().len());
    let bool_schema = PropertySchema::new("flag", ValueDomain::Bool);

    let enabled_addr = PropertyAddress::new(
        "scripts/input.hks",
        target.clone(),
        PropertyPath::field("enabled"),
    );
    let advance_addr = PropertyAddress::new(
        "scripts/input.hks",
        target.clone(),
        PropertyPath::field("permissions").child_field("advance"),
    );
    let skip_movie_addr = PropertyAddress::new(
        "scripts/input.hks",
        target.clone(),
        PropertyPath::field("permissions").child_field("skipMovie"),
    );
    let permissions_addr = PropertyAddress::new(
        "scripts/input.hks",
        target.clone(),
        PropertyPath::field("permissions"),
    );
    let show_prompt_addr = PropertyAddress::new(
        "scripts/input.hks",
        target,
        PropertyPath::field("hints").child_field("showPrompt"),
    );

    // 1. Mixed `Driven` sibling (`!isCutscene`) + literal (`advance: false`) + omitted (`skipMovie`).
    let enabled_snap = session.read(&project, &enabled_addr, &bool_schema);
    assert_eq!(
        enabled_snap.value,
        ReadValue::Driven {
            expr_source: "!isCutscene".into(),
            mode: ExpressionMode::Immediate,
            inferred_type_ok: true,
        }
    );
    assert_eq!(enabled_snap.presence, Presence::Explicit);

    let advance_snap = session.read(&project, &advance_addr, &bool_schema);
    assert_eq!(
        advance_snap.value.as_literal(),
        Some(&PropertyLiteral::Bool(false))
    );

    // `InputPermissions` has `ReplaceWithDefaults` (`default_const = true`), whereas `InputPatch`
    // has `SparseMerge` (omitted fields have `effective_default = None`).
    let skip_snap = session.read(&project, &skip_movie_addr, &bool_schema);
    assert_eq!(skip_snap.presence, Presence::Absent);
    assert_eq!(
        skip_snap.value,
        ReadValue::Omitted {
            effective_default: Some(PropertyLiteral::Bool(true))
        }
    );

    // 2. Insert `skipMovie: false` inside `permissions`, preserving comments & `!isCutscene`.
    session
        .commit(
            &mut project,
            &skip_movie_addr,
            &bool_schema,
            LeafWrite::SetLiteral(PropertyLiteral::Bool(false)),
            None,
            None,
        )
        .expect("insert skipMovie");
    assert!(
        project.documents["scripts/input.hks"]
            .source
            .contains("permissions: .{ advance: false, skipMovie: false }")
    );
    assert!(
        project.documents["scripts/input.hks"]
            .source
            .contains("// 过场演出期间由剧情状态变量动态控制总开关\n")
    );

    // 3. Revert `skipMovie`, then revert `advance`:
    //    Because `InputPermissions` declares `EmptyContainerPolicy::Preserve` (`ReplaceWithDefaults`),
    //    `permissions: .{}` MUST remain in source (Astra §5.5 P0)!
    session
        .revert_to_default(&mut project, &skip_movie_addr, &bool_schema, None, None)
        .expect("revert skipMovie");
    session
        .revert_to_default(&mut project, &advance_addr, &bool_schema, None, None)
        .expect("revert advance");
    let after_advance_revert = &project.documents["scripts/input.hks"].source;
    assert!(
        after_advance_revert.contains("permissions: .{}"),
        "EmptyContainerPolicy::Preserve must preserve `permissions: .{{}}`, got:\n{after_advance_revert}"
    );

    // 4. Revert `hints.showPrompt`:
    //    Because `hints` (`InputHints`) declares `EmptyContainerPolicy::PruneIfEquivalentToAbsent`,
    //    reverting its sole child automatically cascade-prunes `hints: .{ ... }`!
    session
        .revert_to_default(&mut project, &show_prompt_addr, &bool_schema, None, None)
        .expect("revert showPrompt with cascade prune");
    assert!(
        !project.documents["scripts/input.hks"]
            .source
            .contains("hints"),
        "PruneIfEquivalentToAbsent should prune empty `hints`, got:\n{}",
        project.documents["scripts/input.hks"].source
    );

    // 5. Revert `permissions` whole-group, then revert `enabled` (removing comment-less root or keeping comment):
    //    Even when ALL fields in `story.withInput`'s required root `.{}` argument are reverted,
    //    the required `.{}` argument is NEVER deleted (`story.withInput(.{ ... }) { ... }`, NEVER `story.withInput() { ... }`)!
    let perm_schema = PropertySchema::new(
        "permissions",
        ValueDomain::Struct(StructSchemaRef::new("Story.InputPermissions")),
    );
    session
        .revert_to_default(&mut project, &permissions_addr, &perm_schema, None, None)
        .expect("revert whole permissions");
    session
        .revert_to_default(&mut project, &enabled_addr, &bool_schema, None, None)
        .expect("revert enabled");

    let final_src = &project.documents["scripts/input.hks"].source;
    assert!(
        final_src.starts_with("story.withInput(.{"),
        "required root `.{{}}` argument of story.withInput must never be deleted, got:\n{final_src}"
    );
    assert!(final_src.contains("// 过场演出期间由剧情状态变量动态控制总开关\n"));
    assert!(final_src.contains("\"akari\": \"请稍等一下……\""));
    assert!(hiraku_script::parse_program(final_src).is_ok());
}

// ============================================================================
// 3. Flagship Vertical Slice 3: `settings.hson` Comments, CRLF, Tuples & Revert
// ============================================================================

#[test]
fn vertical_slice_3_settings_hson_lossless_crlf_comments_tuples_revert_and_conditions() {
    let bundle = build_test_schema_bundle();
    let settings_src = concat!(
        ".{\r\n",
        "    name: \"Project Hiraku Demo\",\r\n",
        "    // 设计基准分辨率（保持元组圆括号写法）\r\n",
        "    canvasSize: (1920, 1080),\r\n",
        "    // Compatibility mode for legacy art\r\n",
        "    blendSpace: .srgb,\r\n",
        "    rendering: .{\r\n",
        "        hdr: false,\r\n",
        "        tonemapping: \"tonyMcMapface\",\r\n",
        "    },\r\n",
        "}\r\n",
    );

    let mut project = new_in_memory_project(&[], &[("settings.hson", settings_src)]);
    assert_eq!(project.canvas_size, (1920, 1080));
    assert_eq!(project.blend_space, hiraku_engine::BlendSpace::Srgb);

    let mut session = PropertySession::new().with_schema_bundles(vec![bundle]);
    let target = TargetId::hson_root("Data.ProjectSettings");

    let mut canvas_schema = PropertySchema::new(
        "canvasSize",
        ValueDomain::VecN {
            dim: 2,
            scalar: ScalarKind::Int,
        },
    );
    canvas_schema.subtype = PropertySubType::Vec2Size;
    let blend_schema = PropertySchema::new(
        "blendSpace",
        ValueDomain::Enum(EnumSchemaRef::new("Data.BlendSpace")),
    );
    let tone_schema = PropertySchema::new("tonemapping", ValueDomain::String);

    let canvas_addr =
        PropertyAddress::new("settings.hson", target.clone(), PropertyPath::field("canvasSize"));
    let blend_addr =
        PropertyAddress::new("settings.hson", target.clone(), PropertyPath::field("blendSpace"));
    let tone_addr = PropertyAddress::new(
        "settings.hson",
        target,
        PropertyPath::field("rendering").child_field("tonemapping"),
    );

    // 1. HSON strictly forbids `fx` driver expressions (Astra §6.1).
    let canvas_snap = session.read(&project, &canvas_addr, &canvas_schema);
    assert!(!canvas_snap.capabilities.allow_driver);
    assert!(
        session
            .commit(
                &mut project,
                &canvas_addr,
                &canvas_schema,
                LeafWrite::SetDriverExpr {
                    channel: None,
                    expr_source: "dynamicSize".into(),
                    mode: ExpressionMode::Immediate,
                },
                None,
                None,
            )
            .is_err()
    );

    // 2. Domain validator rejects invalid `canvasSize: (0, 1080)` before mutating working copy!
    assert!(
        session
            .commit(
                &mut project,
                &canvas_addr,
                &canvas_schema,
                LeafWrite::SetChannels(ChannelEdit::single_channel(
                    0,
                    NumericLiteral::Int(0),
                    2,
                )),
                None,
                None,
            )
            .is_err()
    );
    assert_eq!(
        project.read_hson_text("settings.hson").unwrap(),
        settings_src
    );

    // 3. Scrub + commit `canvasSize` width `1920 -> 2560`: preserves tuple `(...)`, Chinese comment,
    //    CRLF `\r\n`, and trailing comma, while refreshing `project.canvas_size` in memory!
    session
        .scrub_preview(
            &mut project,
            &canvas_addr,
            &canvas_schema,
            LeafWrite::SetChannels(ChannelEdit::single_channel(
                0,
                NumericLiteral::Int(2200),
                2,
            )),
            None,
            None,
        )
        .expect("scrub w=2200");
    session
        .commit(
            &mut project,
            &canvas_addr,
            &canvas_schema,
            LeafWrite::SetChannels(ChannelEdit::single_channel(
                0,
                NumericLiteral::Int(2560),
                2,
            )),
            None,
            None,
        )
        .expect("commit w=2560");
    assert_eq!(project.canvas_size, (2560, 1080));
    assert_eq!(project.hson_document("settings.hson").unwrap().undo_stack.len(), 1);

    // 4. Kleene 3-valued condition evaluation: `rendering.tonemapping` `active_when: Eq("../hdr", true)` -> `False`.
    let active_cond = ConditionExpr::Eq("../hdr".into(), PropertyLiteral::bool(true));
    assert_eq!(
        session.eval_condition_at(&project, &tone_addr, &active_cond),
        TruthValue::False
    );
    let _ = tone_schema;

    // 5. Revert `blendSpace: .srgb`: deletes ONLY the `blendSpace: .srgb,\r\n` line while preserving
    //    `// Compatibility mode for legacy art\r\n`, Chinese comments, CRLFs, and trailing commas,
    //    and refreshes `project.blend_space` back to `BlendSpace::Linear`!
    let blend_snap = session.read(&project, &blend_addr, &blend_schema);
    assert!(blend_snap.is_overridden());
    session
        .revert_to_default(&mut project, &blend_addr, &blend_schema, None, None)
        .expect("revert blendSpace");

    let expected_after_revert = concat!(
        ".{\r\n",
        "    name: \"Project Hiraku Demo\",\r\n",
        "    // 设计基准分辨率（保持元组圆括号写法）\r\n",
        "    canvasSize: (2560, 1080),\r\n",
        "    // Compatibility mode for legacy art\r\n",
        "    rendering: .{\r\n",
        "        hdr: false,\r\n",
        "        tonemapping: \"tonyMcMapface\",\r\n",
        "    },\r\n",
        "}\r\n",
    );
    assert_eq!(
        project.read_hson_text("settings.hson").unwrap(),
        expected_after_revert
    );
    assert_eq!(project.blend_space, hiraku_engine::BlendSpace::Linear);

    let post_revert_snap = session.read(&project, &blend_addr, &blend_schema);
    assert_eq!(post_revert_snap.presence, Presence::Absent);
    assert_eq!(
        post_revert_snap.override_state,
        OverrideState::DefaultImplicit
    );
    assert_eq!(
        post_revert_snap.value,
        ReadValue::Omitted {
            effective_default: Some(PropertyLiteral::unit_enum("linear"))
        }
    );

    // Undo twice restores `blendSpace: .srgb` and `canvasSize: (1920, 1080)` along with derived state!
    assert!(project.undo_hson("settings.hson"));
    assert_eq!(project.blend_space, hiraku_engine::BlendSpace::Srgb);
    assert!(project.undo_hson("settings.hson"));
    assert_eq!(project.canvas_size, (1920, 1080));
    assert_eq!(
        project.read_hson_text("settings.hson").unwrap(),
        settings_src
    );
}

// ============================================================================
// 4. Astra §4.7 P0: Structural Call-Argument Revert & Declaration-Ordered Insertion
// ============================================================================

#[test]
fn structural_call_argument_revert_and_insertion_preserve_bindings_comments_and_eval_order() {
    let bundle = build_test_schema_bundle();
    let foo_key = CallableKey::global(ScriptDomain::Story, "foo");
    let b_schema = PropertySchema::new("b", ValueDomain::Int);
    let c_schema = PropertySchema::new("c", ValueDomain::Int);

    // Table from Astra §4.7:
    // 1. `foo(1, 8)` Revert `b` -> `foo(1)`
    // 2. `foo(1, 8, 9)` Revert `c` -> `foo(1, 8)`
    // 3. `foo(1, 8, 9)` Revert `b` -> `foo(1, c: 9)`
    // 4. `foo(1, b: 8, c: 9)` Revert `b` -> `foo(1, c: 9)`
    // 5. `foo(1, c: 9)` Set `b = 7` -> `foo(1, b: 7, c: 9)`
    let cases = [
        ("foo(1, 8)\n", "b", "foo(1)\n"),
        ("foo(1, 8, 9)\n", "c", "foo(1, 8)\n"),
        ("foo(1, 8, 9)\n", "b", "foo(1, c: 9)\n"),
        ("foo(1, b: 8, c: 9)\n", "b", "foo(1, c: 9)\n"),
    ];
    for (input, prop, expected) in cases {
        let mut project = new_in_memory_project(&[("scripts/foo.hks", input)], &[]);
        let mut session = PropertySession::new().with_schema_bundles(vec![bundle.clone()]);
        let addr = PropertyAddress::new(
            "scripts/foo.hks",
            TargetId::hks_invocation(foo_key.clone(), 0..input.trim_end().len()),
            PropertyPath::root_prop(prop),
        );
        let schema = if prop == "b" { &b_schema } else { &c_schema };
        session
            .revert_to_default(&mut project, &addr, schema, None, None)
            .unwrap_or_else(|e| panic!("failed reverting `{prop}` on `{input}`: {e}"));
        assert_eq!(project.documents["scripts/foo.hks"].source, expected);
    }

    // Setting omitted `b = 7` on `foo(1, c: 9)` inserts `b: 7` in declaration order -> `foo(1, b: 7, c: 9)`!
    let mut project = new_in_memory_project(&[("scripts/foo.hks", "foo(1, c: 9)\n")], &[]);
    let mut session = PropertySession::new().with_schema_bundles(vec![bundle.clone()]);
    let b_addr = PropertyAddress::new(
        "scripts/foo.hks",
        TargetId::hks_invocation(foo_key.clone(), 0.."foo(1, c: 9)".len()),
        PropertyPath::root_prop("b"),
    );
    let b_snap = session.read(&project, &b_addr, &b_schema);
    assert_eq!(b_snap.presence, Presence::Absent);
    assert_eq!(
        b_snap.value,
        ReadValue::Omitted {
            effective_default: Some(PropertyLiteral::int(3))
        }
    );
    session
        .commit(
            &mut project,
            &b_addr,
            &b_schema,
            LeafWrite::SetLiteral(PropertyLiteral::int(7)),
            None,
            None,
        )
        .expect("insert omitted b=7");
    assert_eq!(
        project.documents["scripts/foo.hks"].source,
        "foo(1, b: 7, c: 9)\n"
    );

    // Multiline call with side-effecting `nextValue()` and inline `/* timing */` comment (Astra §4.7!):
    let side_effect_src = concat!(
        "foo(\n",
        "    1,\n",
        "    8,\n",
        "    /* timing */ nextValue()\n",
        ")\n",
    );
    let expected_side_effect = concat!(
        "foo(\n",
        "    1,\n",
        "    /* timing */ c: nextValue()\n",
        ")\n",
    );
    let mut proj_se = new_in_memory_project(&[("scripts/se.hks", side_effect_src)], &[]);
    let b_se_addr = PropertyAddress::new(
        "scripts/se.hks",
        TargetId::hks_invocation(foo_key.clone(), 0..side_effect_src.trim_end().len()),
        PropertyPath::root_prop("b"),
    );
    session
        .revert_to_default(&mut proj_se, &b_se_addr, &b_schema, None, None)
        .expect("revert b preserving /* timing */ nextValue()");
    assert_eq!(
        proj_se.documents["scripts/se.hks"].source,
        expected_side_effect
    );

    // Astra §13 #6: Execute BOTH pre-Revert and post-Revert HKS programs in `hiraku_script` VM
    // with a mutable side-effect counter & execution trace (`nextValue()` incrementing `callCount`
    // and appending order to `trace`), asserting identical execution count (`1`) and identical
    // runtime values!
    let vm_harness_prelude = concat!(
        "global var callCount = 0\n",
        "global var trace = \"\"\n",
        "fn nextValue() -> Int {\n",
        "    callCount = callCount + 1\n",
        "    trace = \"${trace}N${callCount}\"\n",
        "    return 9\n",
        "}\n",
        "fn foo(a: Int, b: Int = 3, c: Int = 5) {\n",
        "    emitTrace(\"foo:${a}:${b}:${c}:count=${callCount}:trace=${trace}\")\n",
        "}\n",
    );
    let pre_se_traces = eval_hks_vm_traces(&format!("{vm_harness_prelude}{side_effect_src}"));
    let post_se_traces = eval_hks_vm_traces(&format!(
        "{vm_harness_prelude}{}",
        proj_se.documents["scripts/se.hks"].source
    ));
    assert_eq!(
        pre_se_traces,
        vec!["foo:1:8:9:count=1:trace=N1".to_string()]
    );
    assert_eq!(
        post_se_traces,
        vec!["foo:1:3:9:count=1:trace=N1".to_string()]
    );

    // Also verify exact value + side-effect equivalence when reverting an explicit default `b = 3`:
    let explicit_default_src = "foo(\n    1,\n    3,\n    /* timing */ nextValue()\n)\n";
    let mut proj_eq = new_in_memory_project(&[("scripts/eq.hks", explicit_default_src)], &[]);
    let b_eq_addr = PropertyAddress::new(
        "scripts/eq.hks",
        TargetId::hks_invocation(foo_key, 0..explicit_default_src.trim_end().len()),
        PropertyPath::root_prop("b"),
    );
    let pre_eq_traces = eval_hks_vm_traces(&format!("{vm_harness_prelude}{explicit_default_src}"));
    session
        .revert_to_default(&mut proj_eq, &b_eq_addr, &b_schema, None, None)
        .expect("revert explicit default b=3");
    let post_eq_traces = eval_hks_vm_traces(&format!(
        "{vm_harness_prelude}{}",
        proj_eq.documents["scripts/eq.hks"].source
    ));
    assert_eq!(
        pre_eq_traces,
        vec!["foo:1:3:9:count=1:trace=N1".to_string()]
    );
    assert_eq!(pre_eq_traces, post_eq_traces);
}

// ============================================================================
// 5. Transaction Invariants: 300-Step Scrub, 80-Entry Undo Stack, External Edit, Stale `.pose`
// ============================================================================

#[test]
fn scrub_300_steps_records_single_undo_and_full_80_undo_cancel_evicts_nothing() {
    let bundle = build_test_schema_bundle();
    let tint_schema = srgb_byte_color_schema("tint");
    let char_key = CallableKey::global(ScriptDomain::Story, "char");
    let initial = "char(\"akari\").tint(255, 128, 64, fadeAlpha)\n";

    let mut project = new_in_memory_project(&[("scripts/scrub.hks", initial)], &[]);
    let preview_rec = SharedPreviewRecorder::new();
    let mut session = PropertySession::new().with_schema_bundles(vec![bundle]);
    session.set_preview_sink(Box::new(preview_rec.clone()));

    let addr = PropertyAddress::new(
        "scripts/scrub.hks",
        TargetId::hks_invocation(char_key, 0..initial.trim_end().len()),
        PropertyPath::modifier("tint"),
    );

    // 1. 300 consecutive scrub steps oscillating across 1-, 2-, and 3-digit byte widths (`0 -> 9 -> 128 -> 255`):
    //    baseline-relative patching must never drift spans and must record ZERO Undo entries until commit!
    for step in 0..300_i64 {
        let r = (step * 7) % 256;
        let g = (step * 13) % 256;
        let b = (step * 29) % 256;
        session
            .scrub_preview(
                &mut project,
                &addr,
                &tint_schema,
                LeafWrite::SetChannels(ChannelEdit::rgba_bytes([r, g, b, 99], ChannelMask::RGBA)),
                None,
                None,
            )
            .expect("scrub step");
        assert_eq!(project.documents["scripts/scrub.hks"].undo_stack.len(), 0);
    }
    session
        .commit(
            &mut project,
            &addr,
            &tint_schema,
            LeafWrite::SetChannels(ChannelEdit::rgba_bytes(
                [12, 34, 56, 78],
                ChannelMask::RGBA,
            )),
            None,
            None,
        )
        .expect("commit after 300 scrubs");

    assert_eq!(
        project.documents["scripts/scrub.hks"].source,
        "char(\"akari\").tint(12, 34, 56, fadeAlpha)\n"
    );
    assert_eq!(
        project.documents["scripts/scrub.hks"].undo_stack.len(),
        1,
        "300 scrub steps + commit must push exactly 1 Undo entry"
    );
    assert!(preview_rec.messages().len() >= 300);

    // 2. Fill `undo_stack` to exact capacity (`MAX_DOCUMENT_UNDO_ENTRIES == 80`), run a multi-step
    //    scrub, and cancel: ZERO historical Undo entries may be evicted!
    {
        let doc = project.documents.get_mut("scripts/scrub.hks").unwrap();
        doc.undo_stack.clear();
        for i in 0..MAX_DOCUMENT_UNDO_ENTRIES {
            doc.undo_stack.push(format!("// history-{i}\n"));
        }
        doc.dirty = false;
        doc.disk_source = doc.source.clone();
    }
    let expected_oldest = project.documents["scripts/scrub.hks"].undo_stack[0].clone();
    let pre_scrub_source = project.documents["scripts/scrub.hks"].source.clone();

    for step in 0..25_i64 {
        session
            .scrub_preview(
                &mut project,
                &addr,
                &tint_schema,
                LeafWrite::SetChannels(ChannelEdit::rgba_bytes(
                    [step, step + 1, step + 2, 255],
                    ChannelMask::RGB,
                )),
                None,
                None,
            )
            .expect("scrub at full capacity");
    }
    assert!(session.cancel_scrub(&mut project));
    let doc = &project.documents["scripts/scrub.hks"];
    assert_eq!(doc.undo_stack.len(), MAX_DOCUMENT_UNDO_ENTRIES);
    assert_eq!(doc.undo_stack[0], expected_oldest);
    assert_eq!(doc.source, pre_scrub_source);
    assert!(!doc.dirty);

    // 3. External edit mid-scrub: stale scrub/commit MUST be rejected without clobbering external edit!
    session
        .scrub_preview(
            &mut project,
            &addr,
            &tint_schema,
            LeafWrite::SetChannels(ChannelEdit::rgba_bytes([1, 2, 3, 255], ChannelMask::RGB)),
            None,
            None,
        )
        .expect("begin scrub before external edit");

    let external_text = "char(\"akari\").tint(200, 210, 220, externalAlpha)\n".to_owned();
    assert!(project.apply_hks_source_edit("scripts/scrub.hks", external_text.clone()));

    let stale_err = session
        .scrub_preview(
            &mut project,
            &addr,
            &tint_schema,
            LeafWrite::SetChannels(ChannelEdit::rgba_bytes([9, 9, 9, 255], ChannelMask::RGB)),
            None,
            None,
        )
        .unwrap_err();
    assert!(matches!(stale_err, SessionError::StaleExternalEdit { .. }));
    assert_eq!(project.documents["scripts/scrub.hks"].source, external_text);
}

#[test]
fn deleting_first_pose_rejects_stale_delayed_events_without_corrupting_second_pose() {
    let bundle = build_test_schema_bundle();
    let char_key = CallableKey::global(ScriptDomain::Story, "char");
    let pose_item_schema = PropertySchema::new("value", ValueDomain::String);
    let initial = "char(\"akari\").pose(\"smile\").pose(\"blush\").show()\n";

    let mut project = new_in_memory_project(&[("scripts/poses.hks", initial)], &[]);
    let mut session = PropertySession::new().with_schema_bundles(vec![bundle]);

    let base_addr = PropertyAddress::new(
        "scripts/poses.hks",
        TargetId::hks_invocation(char_key, 0..initial.trim_end().len()),
        PropertyPath::modifier("pose"),
    );

    let items = session.read_ordered_list_items(&project, &base_addr, "pose", &pose_item_schema);
    assert_eq!(items.len(), 2);
    let stale_first = items[0].clone();
    let stale_second = items[1].clone();

    // Delete the FIRST `.pose("smile")`!
    session
        .commit(
            &mut project,
            &base_addr,
            &pose_item_schema,
            LeafWrite::RemoveListItem {
                index: 0,
                expected_item_id: Some(stale_first.item_id),
            },
            None,
            None,
        )
        .expect("delete first .pose");
    assert_eq!(
        project.documents["scripts/poses.hks"].source,
        "char(\"akari\").pose(\"blush\").show()\n"
    );

    // Delayed event 1: arrives carrying `stale_first.snapshot.anchor` (old `source_generation`) -> rejected!
    let err_anchor = session
        .commit(
            &mut project,
            &stale_first.address,
            &pose_item_schema,
            LeafWrite::SetLiteral(PropertyLiteral::string("angry")),
            stale_first.snapshot.anchor.as_ref(),
            None,
        )
        .unwrap_err();
    assert!(matches!(err_anchor, SessionError::StaleAnchor { .. }));

    // Delayed event 2: arrives WITHOUT anchor, targeting `occurrence: 0` with deleted `stale_first.item_id` -> rejected!
    let err_id_0 = session
        .commit(
            &mut project,
            &stale_first.address,
            &pose_item_schema,
            LeafWrite::SetLiteral(PropertyLiteral::string("angry")),
            None,
            None,
        )
        .unwrap_err();
    assert!(matches!(err_id_0, SessionError::StaleItemIdentity { .. }));

    // Delayed event 3: arrives WITHOUT anchor, targeting old `occurrence: 1` (`stale_second.address`) -> rejected!
    let err_id_1 = session
        .commit(
            &mut project,
            &stale_second.address,
            &pose_item_schema,
            LeafWrite::SetLiteral(PropertyLiteral::string("angry")),
            None,
            None,
        )
        .unwrap_err();
    assert!(matches!(err_id_1, SessionError::StaleItemIdentity { .. }));

    // `.pose("blush")` was NEVER corrupted by any of the 3 delayed events!
    assert_eq!(
        project.documents["scripts/poses.hks"].source,
        "char(\"akari\").pose(\"blush\").show()\n"
    );

    // Freshly re-reading ordered list items gives `blush` at `occurrence: 0` with its preserved `item_id`!
    let updated_items =
        session.read_ordered_list_items(&project, &base_addr, "pose", &pose_item_schema);
    assert_eq!(updated_items.len(), 1);
    assert_eq!(updated_items[0].item_id, stale_second.item_id);
}

// ============================================================================
// 6. UI Post-Block Fluent Chain, `SessionDraftCache`, `Unknown` Condition & Multi-Select Batch
// ============================================================================

#[test]
fn ui_post_block_fluent_chain_draft_cache_unknown_condition_and_multi_select_batch() {
    let bundle = build_test_schema_bundle();
    let button_key = CallableKey::global(ScriptDomain::Ui, "button");
    let ui_src = "button(idx) {\n    text(lbl)\n}.size(.abs(720, 72))\n";

    let mut project = new_in_memory_project(&[("ui/menu.hks", ui_src)], &[]);
    let mut session = PropertySession::new().with_schema_bundles(vec![bundle.clone()]);

    let target = TargetId::hks_invocation(button_key, 0..ui_src.trim_end().len());
    let mut size_schema =
        PropertySchema::new("size", ValueDomain::Enum(EnumSchemaRef::new("Ui.UiSize")));
    size_schema.meta.allow_driver = true;
    size_schema.meta.expression_modes = vec![
        ExpressionMode::Immediate,
        ExpressionMode::ReactiveGetter,
    ];
    let int_schema = PropertySchema::new("width", ValueDomain::Int);

    let size_addr = PropertyAddress::new("ui/menu.hks", target.clone(), PropertyPath::modifier("size"));
    let width_addr = size_addr.child(PathSegment::VariantPayload {
        variant: "abs".into(),
        prop: "width".into(),
    });
    let at_addr = PropertyAddress::new("ui/menu.hks", target, PropertyPath::modifier("at"));

    // 1. Edit payload `width` (`720 -> 800`) on post-block `.size(.abs(720, 72))` without touching `{ text(lbl) }`!
    session
        .commit(
            &mut project,
            &width_addr,
            &int_schema,
            LeafWrite::SetLiteral(PropertyLiteral::int(800)),
            None,
            None,
        )
        .expect("edit post-block .size payload width");
    assert_eq!(
        project.documents["ui/menu.hks"].source,
        "button(idx) {\n    text(lbl)\n}.size(.abs(800, 72))\n"
    );

    // 2. Switch variant `.abs(800, 72) -> .rel(0.5, 0.2)`: `SessionDraftCache` remembers `[800, 72]` for `"abs"`!
    session
        .commit(
            &mut project,
            &size_addr,
            &size_schema,
            LeafWrite::SelectVariant {
                variant: "rel".into(),
                payload: vec![PropertyLiteral::float(0.5), PropertyLiteral::float(0.2)],
            },
            None,
            None,
        )
        .expect("switch to .rel");
    assert_eq!(
        project.documents["ui/menu.hks"].source,
        "button(idx) {\n    text(lbl)\n}.size(.rel(0.5, 0.2))\n"
    );
    assert_eq!(
        session.draft_cache().variant_payload(&size_addr, "abs"),
        Some([PropertyLiteral::int(800), PropertyLiteral::int(72)].as_slice())
    );

    // 3. Toggle to ReactiveGetter `fx` (`{ computedSize }`) and verify `SessionDraftCache` remembers `.rel(0.5, 0.2)`!
    session
        .commit(
            &mut project,
            &size_addr,
            &size_schema,
            LeafWrite::SetDriverExpr {
                channel: None,
                expr_source: "computedSize".into(),
                mode: ExpressionMode::ReactiveGetter,
            },
            None,
            None,
        )
        .expect("bind reactive getter driver");
    assert_eq!(
        project.documents["ui/menu.hks"].source,
        "button(idx) {\n    text(lbl)\n}.size({ computedSize })\n"
    );
    assert!(session.draft_cache().pre_driver_literal(&size_addr, None).is_some());

    // 4. Lazy insertion of `.at(.abs(120, 340))` onto the post-block UI chain!
    session
        .commit(
            &mut project,
            &at_addr,
            &size_schema,
            LeafWrite::SelectVariant {
                variant: "abs".into(),
                payload: vec![PropertyLiteral::int(120), PropertyLiteral::int(340)],
            },
            None,
            None,
        )
        .expect("lazy insert post-block .at");
    assert_eq!(
        project.documents["ui/menu.hks"].source,
        "button(idx) {\n    text(lbl)\n}.size({ computedSize }).at(.abs(120, 340))\n"
    );

    // 5. Kleene 3-valued `TruthValue::Unknown` when `.time(dynamicDuration)` is `Driven` (Astra §9.1)!
    let char_key = CallableKey::global(ScriptDomain::Story, "char");
    let dyn_src = "char(\"akari\").time(dynamicDuration).easing(.quadOut)\n";
    let proj_k3 = new_in_memory_project(&[("scripts/k3.hks", dyn_src)], &[]);
    let easing_addr = PropertyAddress::new(
        "scripts/k3.hks",
        TargetId::hks_invocation(char_key.clone(), 0..dyn_src.trim_end().len()),
        PropertyPath::modifier("easing"),
    );
    let truth = session.eval_condition_at(
        &proj_k3,
        &easing_addr,
        &ConditionExpr::gt_f64("../time", 0.0),
    );
    assert_eq!(truth, TruthValue::Unknown);
    assert!(truth.is_visible_by_default());

    // 6. Multi-select `read_multi` & `commit_multi` across documents with mixed `Driven` alpha!
    let mut proj_multi = new_in_memory_project(
        &[
            ("scripts/a.hks", "char(\"akari\").tint(255, 128, 64, fadeAlpha)\n"),
            ("scripts/b.hks", "char(\"mio\").tint(255, 128, 64, 200)\n"),
        ],
        &[],
    );
    let tint_schema = srgb_byte_color_schema("tint");
    let addr_a = PropertyAddress::new(
        "scripts/a.hks",
        TargetId::hks_invocation(char_key.clone(), 0..43),
        PropertyPath::modifier("tint"),
    );
    let addr_b = PropertyAddress::new(
        "scripts/b.hks",
        TargetId::hks_invocation(char_key, 0..35),
        PropertyPath::modifier("tint"),
    );

    let multi_snap = session.read_multi(&proj_multi, &[addr_a.clone(), addr_b.clone()], &tint_schema);
    if let ReadValue::Composite { channels } = &multi_snap.value {
        assert_eq!(channels[0], ChannelRead::literal_int(255, "255"));
        assert_eq!(channels[1], ChannelRead::literal_int(128, "128"));
        assert_eq!(channels[2], ChannelRead::literal_int(64, "64"));
        assert_eq!(channels[3], ChannelRead::Mixed);
    } else {
        panic!("expected orthogonal ReadValue::Composite on multi-select");
    }

    session
        .commit_multi(
            &mut proj_multi,
            &[addr_a, addr_b],
            &tint_schema,
            LeafWrite::SetChannels(ChannelEdit::rgba_bytes(
                [10, 20, 30, 180],
                ChannelMask::RGBA,
            )),
        )
        .expect("commit_multi across 2 documents");
    assert_eq!(
        proj_multi.documents["scripts/a.hks"].source,
        "char(\"akari\").tint(10, 20, 30, fadeAlpha)\n"
    );
    assert_eq!(
        proj_multi.documents["scripts/b.hks"].source,
        "char(\"mio\").tint(10, 20, 30, 180)\n"
    );
}


// ============================================================================
// 7. Adversarial Edge-Case Regression Tests (Astra High Audit Findings)
// ============================================================================

#[test]
fn adversarial_driver_injection_non_ascii_hex_and_empty_mask_guards() {
    let bundle = build_test_schema_bundle();
    let tint_schema = srgb_byte_color_schema("tint");
    let char_key = CallableKey::global(ScriptDomain::Story, "char");
    let initial = "char(\"akari\")\n";

    let mut project = new_in_memory_project(
        &[("scripts/guard.hks", initial)],
        &[("settings.hson", ".{\n    name: \"Demo\",\n}\n")],
    );
    let mut session = PropertySession::new().with_schema_bundles(vec![bundle]);

    let tint_addr = PropertyAddress::new(
        "scripts/guard.hks",
        TargetId::hks_invocation(char_key.clone(), 0..initial.trim_end().len()),
        PropertyPath::modifier("tint"),
    );
    let mut time_schema = PropertySchema::new("time", ValueDomain::Float);
    time_schema.meta.allow_driver = true;
    let time_addr = PropertyAddress::new(
        "scripts/guard.hks",
        TargetId::hks_invocation(char_key, 0..initial.trim_end().len()),
        PropertyPath::modifier("time"),
    );

    // 1. Paren-escape / fluent-chain injection (`x).show().time(y`) and comma injection (`1, 2`) MUST be rejected!
    for injected in ["x).show().time(y", "1, 2", "a: 1"] {
        assert!(
            session
                .commit(
                    &mut project,
                    &time_addr,
                    &time_schema,
                    LeafWrite::SetDriverExpr {
                        channel: None,
                        expr_source: injected.into(),
                        mode: ExpressionMode::Immediate,
                    },
                    None,
                    None,
                )
                .is_err(),
            "driver injection `{injected}` must be rejected"
        );
    }
    assert_eq!(project.documents["scripts/guard.hks"].source, initial);

    // 2. Non-ASCII hex string `#1é234` (6 UTF-8 bytes) MUST cleanly fail without panicking!
    let _ = project.apply_hks_source_edit(
        "scripts/guard.hks",
        "char(\"akari\").tint(255, 128, 64, 200)\n".into(),
    );
    assert!(
        session
            .commit(
                &mut project,
                &tint_addr,
                &tint_schema,
                LeafWrite::SetLiteral(PropertyLiteral::string("#1é234")),
                None,
                None,
            )
            .is_err()
    );

    // 3. Empty `ChannelMask::NONE` on an absent modifier or absent HSON field MUST leave source untouched!
    let _ = project.apply_hks_source_edit("scripts/guard.hks", initial.into());
    let rep_hks = session
        .commit(
            &mut project,
            &tint_addr,
            &tint_schema,
            LeafWrite::SetChannels(ChannelEdit::rgba_bytes([1, 2, 3, 4], ChannelMask::NONE)),
            None,
            None,
        )
        .expect("empty mask on absent modifier");
    assert!(!rep_hks.changed);
    assert_eq!(project.documents["scripts/guard.hks"].source, initial);

    let canvas_addr = PropertyAddress::new(
        "settings.hson",
        TargetId::hson_root("Data.ProjectSettings"),
        PropertyPath::field("canvasSize"),
    );
    let canvas_schema = PropertySchema::new(
        "canvasSize",
        ValueDomain::VecN {
            dim: 2,
            scalar: ScalarKind::Int,
        },
    );
    let rep_hson = session
        .commit(
            &mut project,
            &canvas_addr,
            &canvas_schema,
            LeafWrite::SetChannels(ChannelEdit::new(
                ChannelMask::NONE,
                vec![NumericLiteral::Int(1280), NumericLiteral::Int(720)],
            )),
            None,
            None,
        )
        .expect("empty mask on absent HSON field");
    assert!(!rep_hson.changed);
    assert_eq!(
        project.read_hson_text("settings.hson").unwrap(),
        ".{\n    name: \"Demo\",\n}\n"
    );
}

#[test]
fn adversarial_same_document_multi_select_comment_only_records_and_hson_list_nested_revert() {
    let bundle = build_test_schema_bundle();
    let tint_schema = srgb_byte_color_schema("tint");
    let char_key = CallableKey::global(ScriptDomain::Story, "char");

    // 1. Same-document multi-select in `.hks` where statement 1 changes byte length (`255, 128, 64` -> `1, 2, 3` = -6 bytes)
    //    before statement 2 in the SAME file!
    let same_doc_hks = concat!(
        "char(\"akari\").tint(255, 128, 64, fadeAlpha)\n",
        "char(\"mio\").tint(255, 128, 64, 200)\n",
    );
    let l2 = same_doc_hks.find("char(\"mio\")").unwrap();
    let same_doc_hson = concat!(
        ".{\n",
        "    // keep inner comment in empty rendering map\n",
        "    rendering: .{\n",
        "        // hdr todo note\n",
        "    },\n",
        "    items: [\n",
        "        .{ id: \"first\", extra: \"dropMe\" },\n",
        "        /* between items */\n",
        "        .{ id: \"second\" },\n",
        "    ],\n",
        "    pair: (10, 20),\n",
        "}\n",
    );

    let mut project = new_in_memory_project(
        &[("scripts/same.hks", same_doc_hks)],
        &[("scene.hson", same_doc_hson)],
    );
    let mut session = PropertySession::new().with_schema_bundles(vec![bundle]);

    let addr1 = PropertyAddress::new(
        "scripts/same.hks",
        TargetId::hks_invocation(char_key.clone(), 0..l2 - 1),
        PropertyPath::modifier("tint"),
    );
    let addr2 = PropertyAddress::new(
        "scripts/same.hks",
        TargetId::hks_invocation(char_key.clone(), l2..same_doc_hks.trim_end().len()),
        PropertyPath::modifier("tint"),
    );
    session
        .commit_multi(
            &mut project,
            &[addr1, addr2],
            &tint_schema,
            LeafWrite::SetChannels(ChannelEdit::rgba_bytes(
                [1, 2, 3, 150],
                ChannelMask::RGBA,
            )),
        )
        .expect("same-document HKS multi-select");
    assert_eq!(
        project.documents["scripts/same.hks"].source,
        concat!(
            "char(\"akari\").tint(1, 2, 3, fadeAlpha)\n",
            "char(\"mio\").tint(1, 2, 3, 150)\n",
        )
    );
    assert_eq!(project.documents["scripts/same.hks"].undo_stack.len(), 1);

    // 2. Inserting into a comment-only empty HSON `.{ // hdr todo note\n }` map MUST preserve the comment!
    let hson_target = TargetId::hson_root("Data.ProjectSettings");
    let hdr_addr = PropertyAddress::new(
        "scene.hson",
        hson_target.clone(),
        PropertyPath::field("rendering").child_field("hdr"),
    );
    let bool_schema = PropertySchema::new("hdr", ValueDomain::Bool);
    session
        .commit(
            &mut project,
            &hdr_addr,
            &bool_schema,
            LeafWrite::SetLiteral(PropertyLiteral::Bool(true)),
            None,
            None,
        )
        .expect("insert into comment-only empty HSON map");
    assert!(
        project
            .read_hson_text("scene.hson")
            .unwrap()
            .contains("// hdr todo note\n")
    );

    // 3. Reverting `items[0].extra` MUST delete ONLY `extra` inside `items[0]`, NEVER the `items` array!
    let item0_extra_addr = PropertyAddress::new(
        "scene.hson",
        hson_target.clone(),
        PropertyPath::field("items")
            .child_index(0)
            .child_field("extra"),
    );
    let str_schema = PropertySchema::new("extra", ValueDomain::String);
    session
        .revert_to_default(&mut project, &item0_extra_addr, &str_schema, None, None)
        .expect("revert items[0].extra");
    let after_nested_revert = project.read_hson_text("scene.hson").unwrap();
    assert!(after_nested_revert.contains("items: ["));
    assert!(after_nested_revert.contains("id: \"first\""));
    assert!(!after_nested_revert.contains("dropMe"));
    assert!(after_nested_revert.contains("/* between items */"));

    // 4. Reordering `items` (`0 -> 1`) preserves `/* between items */`, and removing element 1 of
    //    2-tuple `(10, 20)` preserves singleton 1-tuple syntax `(10,)`!
    let items_addr =
        PropertyAddress::new("scene.hson", hson_target.clone(), PropertyPath::field("items"));
    let list_schema = PropertySchema::new(
        "items",
        ValueDomain::List {
            item: Box::new(str_schema.clone()),
            min_len: None,
            max_len: None,
        },
    );
    session
        .commit(
            &mut project,
            &items_addr,
            &list_schema,
            LeafWrite::MoveListItem {
                from: 0,
                to: 1,
                expected_item_id: None,
            },
            None,
            None,
        )
        .expect("move HSON list item preserving comments");
    assert!(
        project
            .read_hson_text("scene.hson")
            .unwrap()
            .contains("/* between items */")
    );

    let pair_addr = PropertyAddress::new("scene.hson", hson_target, PropertyPath::field("pair"));
    session
        .commit(
            &mut project,
            &pair_addr,
            &list_schema,
            LeafWrite::RemoveListItem {
                index: 1,
                expected_item_id: None,
            },
            None,
            None,
        )
        .expect("remove from 2-tuple preserving singleton comma");
    let pair_patched = project.read_hson_text("scene.hson").unwrap();
    assert!(
        pair_patched.contains("pair: (10,)"),
        "expected valid singleton tuple `(10,)`, got:\n{pair_patched}"
    );
}

#[test]
fn adversarial_lazy_nonzero_param_modifier_commented_arg_edits_and_sticky_poisoned_scrub() {
    let bundle = build_test_schema_bundle();
    let char_key = CallableKey::global(ScriptDomain::Story, "char");
    let foo_key = CallableKey::global(ScriptDomain::Story, "foo");

    let mut project = new_in_memory_project(
        &[
            ("scripts/grade.hks", "char(\"akari\")\n"),
            ("scripts/trail.hks", "foo(1, /* note */ 8,)\n"),
            (
                "scripts/eol.hks",
                "foo(\n    1, // keep-on-1\n    c: 9,\n)\n",
            ),
        ],
        &[],
    );
    let preview_rec = SharedPreviewRecorder::new();
    let mut session = PropertySession::new().with_schema_bundles(vec![bundle]);
    session.set_preview_sink(Box::new(preview_rec.clone()));

    // 1. Lazily editing `colorGrade.contrast` (`ParamId(5)`, skipping optional `brightness` at `ParamId(4)`!)
    //    auto-seeds required RGBA `0..4` and labels `contrast: 0.4`!
    let contrast_addr = PropertyAddress::new(
        "scripts/grade.hks",
        TargetId::hks_invocation(char_key.clone(), 0.."char(\"akari\")".len()),
        PropertyPath::new(vec![
            PathSegment::Modifier("colorGrade".into()),
            PathSegment::RootProp("contrast".into()),
        ]),
    );
    let mut contrast_schema = PropertySchema::new("contrast", ValueDomain::Float);
    contrast_schema.meta.preview = PreviewCapability::LocalOnly;
    session
        .commit(
            &mut project,
            &contrast_addr,
            &contrast_schema,
            LeafWrite::SetLiteral(PropertyLiteral::float(0.4)),
            None,
            None,
        )
        .expect("lazy insert colorGrade.contrast");
    assert_eq!(
        project.documents["scripts/grade.hks"].source,
        "char(\"akari\").colorGrade(255, 255, 255, 255, contrast: 0.4)\n"
    );

    // 2. Reverting `b` in `foo(1, /* note */ 8,)` keeps `/* note */` and produces valid single-comma HKS!
    let b_schema = PropertySchema::new("b", ValueDomain::Int);
    let trail_b_addr = PropertyAddress::new(
        "scripts/trail.hks",
        TargetId::hks_invocation(foo_key.clone(), 0.."foo(1, /* note */ 8,)".len()),
        PropertyPath::root_prop("b"),
    );
    session
        .revert_to_default(&mut project, &trail_b_addr, &b_schema, None, None)
        .expect("revert b in foo(1, /* note */ 8,)");
    let trail_out = &project.documents["scripts/trail.hks"].source;
    assert!(trail_out.contains("/* note */"));
    assert!(!trail_out.contains(",,"));
    assert!(hiraku_script::parse_program(trail_out).is_ok());

    // 3. Inserting omitted `b = 7` into `foo(\n    1, // keep-on-1\n    c: 9,\n)` keeps `// keep-on-1` on `1`'s line!
    let eol_b_addr = PropertyAddress::new(
        "scripts/eol.hks",
        TargetId::hks_invocation(foo_key, 0..34),
        PropertyPath::root_prop("b"),
    );
    session
        .commit(
            &mut project,
            &eol_b_addr,
            &b_schema,
            LeafWrite::SetLiteral(PropertyLiteral::int(7)),
            None,
            None,
        )
        .expect("insert b after inline comment");
    assert_eq!(
        project.documents["scripts/eol.hks"].source,
        "foo(\n    1, // keep-on-1\n    b: 7,\n    c: 9,\n)\n"
    );

    // 4. Sticky poisoned scrub: after an external edit rejects `scrub_preview`, an unanchored
    //    trailing pointer-release `commit(..., None, None)` MUST ALSO be rejected instead of
    //    clobbering the external edit, and `PreviewPayload::Cancel` uses `LocalOnly`!
    let tok = session.mint_interaction_token();
    session
        .scrub_preview(
            &mut project,
            &contrast_addr,
            &contrast_schema,
            LeafWrite::SetLiteral(PropertyLiteral::float(0.5)),
            None,
            Some(tok),
        )
        .expect("start scrub");

    let ext_grade = "char(\"akari\").colorGrade(255, 255, 255, 255, contrast: 0.9)\n".to_owned();
    assert!(project.apply_hks_source_edit("scripts/grade.hks", ext_grade.clone()));

    // Mid-drag preview detects external edit, poisons the gesture, retires `tok`, and emits LocalOnly Cancel.
    assert!(matches!(
        session.scrub_preview(
            &mut project,
            &contrast_addr,
            &contrast_schema,
            LeafWrite::SetLiteral(PropertyLiteral::float(0.6)),
            None,
            None,
        ),
        Err(SessionError::StaleExternalEdit { .. })
    ));
    // Reusing retired `tok` is rejected by `validate_interaction_token`!
    assert!(matches!(
        session.validate_interaction_token(&tok),
        Err(SessionError::StaleInteraction { .. })
    ));
    // Unanchored pointer-release `commit` on the poisoned scrub is ALSO rejected without overwriting `ext_grade`!
    assert!(matches!(
        session.commit(
            &mut project,
            &contrast_addr,
            &contrast_schema,
            LeafWrite::SetLiteral(PropertyLiteral::float(0.7)),
            None,
            None,
        ),
        Err(SessionError::StaleExternalEdit { .. })
    ));
    assert_eq!(project.documents["scripts/grade.hks"].source, ext_grade);
    assert!(preview_rec.messages().iter().any(|m| {
        m.capability == PreviewCapability::LocalOnly
            && matches!(m.kind, PreviewPayload::Cancel { .. })
    }));
}

// ============================================================================
// 8. Astra High Final Gate Regressions (`P0-03`, `P0-04`, `P1-02`, `P1-05`)
// ============================================================================

fn eval_hks_vm_traces(source: &str) -> Vec<String> {
    let mut registry = hiraku_script::native::NativeRegistry::<Vec<String>>::new();
    let emit_id = registry
        .register_raw_fn(
            "emitTrace",
            hiraku_script::NativeEffect::Effect,
            |out: &mut Vec<String>, call| {
                match &call.arguments[0].value {
                    hiraku_script::Value::String(s) => out.push(s.to_string()),
                    other => out.push(format!("{other:?}")),
                }
                Ok(hiraku_script::Value::Unit)
            },
        )
        .expect("register emitTrace");
    registry
        .set_signature(
            emit_id,
            hiraku_script::FunctionSignature {
                receiver: None,
                parameters: vec![hiraku_script::ScriptType::String],
                variadic: None,
                result: hiraku_script::ScriptType::Unit,
                auto_bounds: Vec::new(),
            },
        )
        .expect("set emitTrace signature");

    let compiled = hiraku_script::compile_project(
        vec![hiraku_script::ScriptSource {
            path: "main.hks".into(),
            source: source.into(),
            namespace: None,
        }],
        &registry.manifest(),
    )
    .unwrap_or_else(|errs| panic!("expected HKS program to compile cleanly, got {errs:?}:\n{source}"));

    let mut vm = hiraku_script::LinkedVm::new(compiled.program, compiled.paths["main.hks"])
        .expect("LinkedVm::new");
    let mut out = Vec::new();
    for _ in 0..10_000 {
        match vm.step().expect("LinkedVm::step") {
            Some(hiraku_script::LinkedVmEvent::Call(call)) => {
                let res = registry.call(&mut out, &call).expect("native emitTrace call");
                vm.resume(res).expect("LinkedVm::resume");
            }
            Some(hiraku_script::LinkedVmEvent::Completed(_)) => return out,
            _ => {}
        }
    }
    panic!("LinkedVm did not complete within 10_000 steps");
}

#[test]
fn p0_03_driven_scalar_leaf_rejects_set_literal_and_sequential_append_preserves_existing_driven_play() {
    let mut bundle = build_test_schema_bundle();
    let char_key = CallableKey::global(ScriptDomain::Story, "char");
    let play_clip_prop = PropertySchema::new("clip", ValueDomain::String);
    if let Some(char_inv) = bundle.invocations.iter_mut().find(|i| i.callable == char_key) {
        char_inv.fluent_modifiers.push(FluentModifierSchema {
            method_name: "play".into(),
            receiver_type: "ActorBuilder".into(),
            return_type: "ActorBuilder".into(),
            label: "Play Clip".into(),
            group: Some("Motion".into()),
            doc: None,
            pinned: false,
            cardinality: FluentCardinality::Sequential,
            order: 78,
            is_terminal: false,
            is_statement_commit: false,
            preview: PreviewCapability::None,
            visible_when: None,
            enabled_when: None,
            active_when: None,
            overloads: vec![InvocationVariantSchema {
                signature: SignatureKey::new("ActorBuilder::play(String)->ActorBuilder"),
                params: vec![ParamDecl {
                    id: ParamId::new(0),
                    names: ParamNames::from_external("clip", "Clip"),
                    type_name: "String".into(),
                    domain: ValueDomain::String,
                    omission: ParameterOmission::Required,
                    expression_modes: vec![ExpressionMode::Immediate],
                    is_trailing_callable: false,
                }],
                projections: vec![ProjectedProperty::new(
                    ArgProjection::single(ParamId::new(0)),
                    play_clip_prop.clone(),
                )],
                return_type: "ActorBuilder".into(),
                doc: None,
            }],
        });
    }

    let play_src = "char(\"akari\").play(dynamicClip)\n";
    let input_src = "story.withInput(.{ enabled: !isCutscene }) {\n    \"Akari\": \"Hi\"\n}\n";
    let mut project = new_in_memory_project(
        &[
            ("scripts/play.hks", play_src),
            ("scripts/input.hks", input_src),
        ],
        &[],
    );
    let mut session = PropertySession::new().with_schema_bundles(vec![bundle]);

    // 1. Direct `SetLiteral` on an existing `Driven` scalar leaf (`dynamicClip`) MUST fail with
    //    `SessionError::ReadOnlyProperty` instead of silently clobbering the HKS expression!
    let play_addr = PropertyAddress::new(
        "scripts/play.hks",
        TargetId::hks_invocation(char_key.clone(), 0..play_src.trim_end().len()),
        PropertyPath::modifier("play"),
    );
    assert!(matches!(
        session.commit(
            &mut project,
            &play_addr,
            &play_clip_prop,
            LeafWrite::SetLiteral(PropertyLiteral::string("idle")),
            None,
            None,
        ),
        Err(SessionError::ReadOnlyProperty { .. })
    ));
    assert_eq!(project.documents["scripts/play.hks"].source, play_src);

    // 2. Direct `SetLiteral` on a `Driven` HKS record field (`enabled: !isCutscene`) MUST ALSO
    //    fail with `SessionError::ReadOnlyProperty`!
    let with_input_key = CallableKey::namespaced(ScriptDomain::Story, "story", "withInput");
    let enabled_addr = PropertyAddress::new(
        "scripts/input.hks",
        TargetId::hks_invocation(with_input_key, 0..input_src.trim_end().len()),
        PropertyPath::field("enabled"),
    );
    let enabled_schema = PropertySchema::new("enabled", ValueDomain::Bool);
    assert!(matches!(
        session.commit(
            &mut project,
            &enabled_addr,
            &enabled_schema,
            LeafWrite::SetLiteral(PropertyLiteral::bool(true)),
            None,
            None,
        ),
        Err(SessionError::ReadOnlyProperty { .. })
    ));
    assert_eq!(project.documents["scripts/input.hks"].source, input_src);

    // 3. `AppendSequentialModifier` appends a brand-new `.play("breathe")` link WITHOUT overwriting
    //    `dynamicClip`, and `read_ordered_list_items` tracks both occurrences independently!
    session
        .commit(
            &mut project,
            &play_addr,
            &play_clip_prop,
            LeafWrite::AppendSequentialModifier(Box::new(LeafWrite::SetLiteral(
                PropertyLiteral::string("breathe"),
            ))),
            None,
            None,
        )
        .expect("append sequential .play(\"breathe\")");
    assert_eq!(
        project.documents["scripts/play.hks"].source,
        "char(\"akari\").play(dynamicClip).play(\"breathe\")\n"
    );

    let updated_base = PropertyAddress::new(
        "scripts/play.hks",
        TargetId::hks_invocation(
            char_key,
            0..project.documents["scripts/play.hks"].source.trim_end().len(),
        ),
        PropertyPath::root(),
    );
    let occs = session.read_ordered_list_items(&project, &updated_base, "play", &play_clip_prop);
    assert_eq!(occs.len(), 2);
    assert!(matches!(occs[0].snapshot.value, ReadValue::Driven { .. }));
    assert_eq!(
        occs[1].snapshot.value.effective_literal(),
        Some(&PropertyLiteral::string("breathe"))
    );
}

#[test]
fn p0_04_hks_string_literal_escapes_dollar_brace_interpolation_and_executes_in_vm() {
    let mut bundle = build_test_schema_bundle();
    let echo_key = CallableKey::global(ScriptDomain::Story, "echoMsg");
    let msg_prop = PropertySchema::new("msg", ValueDomain::String);
    bundle.invocations.push(InvocationSchema {
        callable: echo_key.clone(),
        display_name: "Echo".into(),
        category: None,
        icon: None,
        doc: None,
        role: CallableRole::Ordinary,
        is_awaitable: false,
        is_statement_commit: true,
        preview: PreviewCapability::None,
        overloads: vec![InvocationVariantSchema {
            signature: SignatureKey::new("echoMsg(String)->Unit"),
            params: vec![ParamDecl {
                id: ParamId::new(0),
                names: ParamNames::from_external("msg", "Message"),
                type_name: "String".into(),
                domain: ValueDomain::String,
                omission: ParameterOmission::Required,
                expression_modes: vec![ExpressionMode::Immediate],
                is_trailing_callable: false,
            }],
            projections: vec![ProjectedProperty::new(
                ArgProjection::single(ParamId::new(0)),
                msg_prop.clone(),
            )],
            return_type: "Unit".into(),
            doc: None,
        }],
        fluent_modifiers: Vec::new(),
    });

    let initial = "echoMsg(\"placeholder\")\n";
    let mut project = new_in_memory_project(&[("scripts/interp.hks", initial)], &[]);
    let mut session = PropertySession::new().with_schema_bundles(vec![bundle]);

    for raw_text in [
        "${playerName}",
        "cost: $100 & ${missingVar} + \\${literal}",
    ] {
        let cur_len = project.documents["scripts/interp.hks"]
            .source
            .trim_end()
            .len();
        let addr = PropertyAddress::new(
            "scripts/interp.hks",
            TargetId::hks_invocation(echo_key.clone(), 0..cur_len),
            PropertyPath::root_prop("msg"),
        );
        session
            .commit(
                &mut project,
                &addr,
                &msg_prop,
                LeafWrite::SetLiteral(PropertyLiteral::string(raw_text)),
                None,
                None,
            )
            .expect("commit string containing ${...} without injecting HKS interpolation");

        let emitted = project.documents["scripts/interp.hks"].source.clone();
        assert!(
            emitted.contains("\\${"),
            "emitted HKS string literal must escape `${{`, got: {emitted}"
        );

        // Re-reading via `PropertySession` MUST report `ReadValue::Literal` (NOT `Driven`)!
        let reread_addr = PropertyAddress::new(
            "scripts/interp.hks",
            TargetId::hks_invocation(echo_key.clone(), 0..emitted.trim_end().len()),
            PropertyPath::root_prop("msg"),
        );
        let snap = session.read(&project, &reread_addr, &msg_prop);
        assert_eq!(
            snap.value.effective_literal(),
            Some(&PropertyLiteral::string(raw_text)),
            "escaped `${{...}}` string must read back as an exact PropertyLiteral::String, got {:?}",
            snap.value
        );

        // Compiling and executing in `hiraku_script` VM (with NO `playerName` or `missingVar` in scope!)
        // MUST succeed with zero compile errors and evaluate to `raw_text`!
        let vm_program = format!("fn echoMsg(msg: String) {{\n    emitTrace(msg)\n}}\n{emitted}");
        let vm_out = eval_hks_vm_traces(&vm_program);
        assert_eq!(vm_out, vec![raw_text.to_string()]);
    }
}

#[test]
fn p1_02_multi_channel_composite_revert_omits_all_defaulted_rgba_arguments_and_relabels_trailing() {
    let mut bundle = build_test_schema_bundle();
    let stinger_key = CallableKey::global(ScriptDomain::Story, "triggerStinger");
    let aura_prop = srgb_byte_color_schema("aura");
    bundle.invocations.push(InvocationSchema {
        callable: stinger_key.clone(),
        display_name: "Trigger Stinger".into(),
        category: None,
        icon: None,
        doc: None,
        role: CallableRole::Ordinary,
        is_awaitable: false,
        is_statement_commit: true,
        preview: PreviewCapability::None,
        overloads: vec![InvocationVariantSchema {
            signature: SignatureKey::new("triggerStinger(String,Int,Int,Int,Int,String)->Unit"),
            params: vec![
                make_param(
                    0,
                    "cue",
                    "String",
                    ValueDomain::String,
                    ParameterOmission::Required,
                ),
                make_param(
                    1,
                    "r",
                    "Int",
                    ValueDomain::Int,
                    ParameterOmission::DefaultConst(PropertyLiteral::int(255)),
                ),
                make_param(
                    2,
                    "g",
                    "Int",
                    ValueDomain::Int,
                    ParameterOmission::DefaultConst(PropertyLiteral::int(200)),
                ),
                make_param(
                    3,
                    "b",
                    "Int",
                    ValueDomain::Int,
                    ParameterOmission::DefaultConst(PropertyLiteral::int(120)),
                ),
                make_param(
                    4,
                    "a",
                    "Int",
                    ValueDomain::Int,
                    ParameterOmission::DefaultConst(PropertyLiteral::int(255)),
                ),
                make_param(
                    5,
                    "tag",
                    "String",
                    ValueDomain::String,
                    ParameterOmission::DefaultConst(PropertyLiteral::string("burst")),
                ),
            ],
            projections: vec![
                ProjectedProperty::new(
                    ArgProjection::single(ParamId::new(0)),
                    PropertySchema::new("cue", ValueDomain::String),
                ),
                ProjectedProperty::new(
                    ArgProjection::composite_slice(
                        ParamId::new(1),
                        [("R", 255.0), ("G", 200.0), ("B", 120.0), ("A", 255.0)],
                    ),
                    aura_prop.clone(),
                ),
                ProjectedProperty::new(
                    ArgProjection::single(ParamId::new(5)),
                    PropertySchema::new("tag", ValueDomain::String),
                ),
            ],
            return_type: "Unit".into(),
            doc: None,
        }],
        fluent_modifiers: Vec::new(),
    });

    let initial = "triggerStinger(\"sfx/click\", 32, 144, 240, 255, \"spark\")\n";
    let mut project = new_in_memory_project(&[("scripts/stinger.hks", initial)], &[]);
    let mut session = PropertySession::new().with_schema_bundles(vec![bundle]);

    let aura_addr = PropertyAddress::new(
        "scripts/stinger.hks",
        TargetId::hks_invocation(stinger_key, 0..initial.trim_end().len()),
        PropertyPath::root_prop("aura"),
    );
    let snap = session.read(&project, &aura_addr, &aura_prop);
    assert!(snap.capabilities.can_revert);
    assert!(matches!(
        snap.override_state,
        OverrideState::ExplicitOverride {
            revert: RevertSemantics::OmitCallArgument { .. }
        }
    ));

    session
        .revert_to_default(&mut project, &aura_addr, &aura_prop, None, None)
        .expect("omit all 4 defaulted RGBA composite args in one verified EditPlan");
    assert_eq!(
        project.documents["scripts/stinger.hks"].source,
        "triggerStinger(\"sfx/click\", tag: \"spark\")\n"
    );
}

#[test]
fn p0_c_driven_enum_payload_arguments_report_driven_and_reject_set_literal() {
    let bundle = build_test_schema_bundle();
    let button_key = CallableKey::global(ScriptDomain::Ui, "button");
    let int_schema = PropertySchema::new("width", ValueDomain::Int);

    for (doc_name, expr_spelling, ui_src) in [
        (
            "ui/var_payload.hks",
            "computedWidth",
            "button(idx) {\n    text(lbl)\n}.size(.abs(computedWidth, 72))\n",
        ),
        (
            "ui/call_payload.hks",
            "calcWidth()",
            "button(idx) {\n    text(lbl)\n}.size(.abs(calcWidth(), 72))\n",
        ),
    ] {
        let mut project = new_in_memory_project(&[(doc_name, ui_src)], &[]);
        let mut session = PropertySession::new().with_schema_bundles(vec![bundle.clone()]);
        let target = TargetId::hks_invocation(button_key.clone(), 0..ui_src.trim_end().len());
        let width_addr = PropertyAddress::new(
            doc_name,
            target,
            PropertyPath::modifier("size").child(PathSegment::VariantPayload {
                variant: "abs".into(),
                prop: "width".into(),
            }),
        );

        let snap = session.read(&project, &width_addr, &int_schema);
        assert!(
            matches!(&snap.value, ReadValue::Driven { expr_source, .. } if expr_source == expr_spelling),
            "expected ReadValue::Driven({expr_spelling}), got {:?}",
            snap.value
        );
        assert!(!snap.capabilities.can_write);
        assert_eq!(snap.capabilities.writable_channels, ChannelMask::NONE);

        // Ordinary `SetLiteral` MUST be rejected with `SessionError::ReadOnlyProperty`!
        assert!(matches!(
            session.commit(
                &mut project,
                &width_addr,
                &int_schema,
                LeafWrite::SetLiteral(PropertyLiteral::int(800)),
                None,
                None,
            ),
            Err(SessionError::ReadOnlyProperty { .. })
        ));
        assert_eq!(project.documents[doc_name].source, ui_src);

        // Explicit `ClearDriver` IS authorized and replaces only the driven width payload!
        session
            .commit(
                &mut project,
                &width_addr,
                &int_schema,
                LeafWrite::ClearDriver {
                    channel: None,
                    restore_literal: PropertyLiteral::int(800),
                },
                None,
                None,
            )
            .expect("explicit ClearDriver on enum payload");
        assert_eq!(
            project.documents[doc_name].source,
            "button(idx) {\n    text(lbl)\n}.size(.abs(800, 72))\n"
        );
    }
}

#[test]
fn p1_a_per_channel_composite_numeric_policy_rejects_out_of_range_alpha_in_hks_writes() {
    let mut bundle = build_test_schema_bundle();
    let rgb_policy = NumericPolicy {
        authoring: NumericRange {
            soft_min: Some(0.0),
            soft_max: Some(255.0),
            hard_min: Some(0.0),
            hard_max: Some(255.0),
            step: 1.0,
            precision: Some(0),
            unit: PropertyUnit::None,
        },
        runtime_contract: Some(NumericContract::bounded(0.0, 255.0)),
    };
    let alpha_ten_policy = NumericPolicy {
        authoring: NumericRange {
            soft_min: Some(0.0),
            soft_max: Some(10.0),
            hard_min: Some(0.0),
            hard_max: Some(10.0),
            step: 1.0,
            precision: Some(0),
            unit: PropertyUnit::None,
        },
        runtime_contract: Some(NumericContract::bounded(0.0, 10.0)),
    };

    let aura_prop = srgb_byte_color_schema("aura"); // top-level numeric is RGB 0..=255!
    let channels = vec![
        hiraku_schema::ChannelProjection::new("R", ParamId::new(0), 255.0)
            .with_numeric(Some(rgb_policy.clone())),
        hiraku_schema::ChannelProjection::new("G", ParamId::new(1), 255.0)
            .with_numeric(Some(rgb_policy.clone())),
        hiraku_schema::ChannelProjection::new("B", ParamId::new(2), 255.0)
            .with_numeric(Some(rgb_policy)),
        hiraku_schema::ChannelProjection::new("A", ParamId::new(3), 10.0)
            .with_numeric(Some(alpha_ten_policy)),
    ];

    let pulse_key = CallableKey::global(ScriptDomain::Story, "pulseLimitedAlpha");
    let overload = InvocationVariantSchema {
        signature: SignatureKey::new("pulseLimitedAlpha(Int,Int,Int,Int)->Unit"),
        params: vec![
            make_param(0, "r", "Int", ValueDomain::Int, ParameterOmission::Required),
            make_param(1, "g", "Int", ValueDomain::Int, ParameterOmission::Required),
            make_param(2, "b", "Int", ValueDomain::Int, ParameterOmission::Required),
            make_param(3, "a", "Int", ValueDomain::Int, ParameterOmission::Required),
        ],
        projections: vec![ProjectedProperty::new(
            ArgProjection::Composite {
                channels: channels.clone(),
            },
            aura_prop.clone(),
        )],
        return_type: "Unit".into(),
        doc: None,
    };
    bundle.invocations.push(InvocationSchema {
        callable: pulse_key.clone(),
        display_name: "Pulse Limited Alpha".into(),
        category: None,
        icon: None,
        doc: None,
        role: CallableRole::Ordinary,
        is_awaitable: false,
        is_statement_commit: true,
        preview: PreviewCapability::None,
        overloads: vec![overload.clone()],
        fluent_modifiers: Vec::new(),
    });
    let char_key = CallableKey::global(ScriptDomain::Story, "char");
    if let Some(char_inv) = bundle.invocations.iter_mut().find(|i| i.callable == char_key) {
        char_inv.fluent_modifiers.push(FluentModifierSchema {
            method_name: "limitedTint".into(),
            receiver_type: "ActorBuilder".into(),
            return_type: "ActorBuilder".into(),
            label: "Limited Tint".into(),
            group: Some("Appearance".into()),
            doc: None,
            pinned: false,
            cardinality: FluentCardinality::Singleton,
            order: 49,
            is_terminal: false,
            is_statement_commit: false,
            preview: PreviewCapability::None,
            visible_when: None,
            enabled_when: None,
            active_when: None,
            overloads: vec![overload],
        });
    }

    let call_src = "pulseLimitedAlpha(200, 120, 40, 5)\n";
    let char_src = "char(\"akari\")\n";
    let mut project = new_in_memory_project(
        &[
            ("scripts/pulse.hks", call_src),
            ("scripts/lazy.hks", char_src),
        ],
        &[],
    );
    let mut session = PropertySession::new().with_schema_bundles(vec![bundle]);

    // 1. Existing composite call write: alpha = 50 MUST fail against channel A's 0..=10 policy!
    let call_addr = PropertyAddress::new(
        "scripts/pulse.hks",
        TargetId::hks_invocation(pulse_key.clone(), 0..call_src.trim_end().len()),
        PropertyPath::root_prop("aura"),
    );
    assert!(
        session
            .commit(
                &mut project,
                &call_addr,
                &aura_prop,
                LeafWrite::SetChannels(ChannelEdit::rgba_bytes([200, 120, 40, 50], ChannelMask::RGBA)),
                None,
                None,
            )
            .is_err(),
        "alpha=50 must be rejected by per-channel numeric policy (0..=10)"
    );
    assert_eq!(project.documents["scripts/pulse.hks"].source, call_src);

    // 2. Lazy modifier insertion: alpha = 50 MUST ALSO fail against channel A's 0..=10 policy!
    let lazy_addr = PropertyAddress::new(
        "scripts/lazy.hks",
        TargetId::hks_invocation(char_key, 0..char_src.trim_end().len()),
        PropertyPath::modifier("limitedTint"),
    );
    assert!(
        session
            .commit(
                &mut project,
                &lazy_addr,
                &aura_prop,
                LeafWrite::SetChannels(ChannelEdit::rgba_bytes([200, 120, 40, 50], ChannelMask::RGBA)),
                None,
                None,
            )
            .is_err()
    );
    assert_eq!(project.documents["scripts/lazy.hks"].source, char_src);

    // 3. In-range alpha = 8 (while RGB = 240 > 10!) succeeds cleanly!
    session
        .commit(
            &mut project,
            &call_addr,
            &aura_prop,
            LeafWrite::SetChannels(ChannelEdit::rgba_bytes([240, 120, 40, 8], ChannelMask::RGBA)),
            None,
            None,
        )
        .expect("RGB=240..255 with alpha=8 within 0..=10 must succeed");
    assert_eq!(
        project.documents["scripts/pulse.hks"].source,
        "pulseLimitedAlpha(240, 120, 40, 8)\n"
    );
}

#[test]
fn p1_b_commented_terminal_composite_revert_omits_all_channels_without_overlap() {
    let mut bundle = build_test_schema_bundle();
    let stinger_key = CallableKey::global(ScriptDomain::Story, "triggerStinger");
    let aura_prop = srgb_byte_color_schema("aura");
    bundle.invocations.push(InvocationSchema {
        callable: stinger_key.clone(),
        display_name: "Trigger Stinger".into(),
        category: None,
        icon: None,
        doc: None,
        role: CallableRole::Ordinary,
        is_awaitable: false,
        is_statement_commit: true,
        preview: PreviewCapability::None,
        overloads: vec![InvocationVariantSchema {
            signature: SignatureKey::new("triggerStinger(String,Int,Int,Int,Int,String)->Unit"),
            params: vec![
                make_param(0, "cue", "String", ValueDomain::String, ParameterOmission::Required),
                make_param(
                    1,
                    "r",
                    "Int",
                    ValueDomain::Int,
                    ParameterOmission::DefaultConst(PropertyLiteral::int(255)),
                ),
                make_param(
                    2,
                    "g",
                    "Int",
                    ValueDomain::Int,
                    ParameterOmission::DefaultConst(PropertyLiteral::int(200)),
                ),
                make_param(
                    3,
                    "b",
                    "Int",
                    ValueDomain::Int,
                    ParameterOmission::DefaultConst(PropertyLiteral::int(120)),
                ),
                make_param(
                    4,
                    "a",
                    "Int",
                    ValueDomain::Int,
                    ParameterOmission::DefaultConst(PropertyLiteral::int(255)),
                ),
                make_param(
                    5,
                    "tag",
                    "String",
                    ValueDomain::String,
                    ParameterOmission::DefaultConst(PropertyLiteral::string("burst")),
                ),
            ],
            projections: vec![
                ProjectedProperty::new(
                    ArgProjection::single(ParamId::new(0)),
                    PropertySchema::new("cue", ValueDomain::String),
                ),
                ProjectedProperty::new(
                    ArgProjection::composite_slice(
                        ParamId::new(1),
                        [("R", 255.0), ("G", 200.0), ("B", 120.0), ("A", 255.0)],
                    ),
                    aura_prop.clone(),
                ),
                ProjectedProperty::new(
                    ArgProjection::single(ParamId::new(5)),
                    PropertySchema::new("tag", ValueDomain::String),
                ),
            ],
            return_type: "Unit".into(),
            doc: None,
        }],
        fluent_modifiers: Vec::new(),
    });

    // Terminal commented 4-channel run (`tag` already omitted, NO trailing comma):
    let commented_terminal = "triggerStinger(\"sfx/click\", 32, /* green */ 144, 240, 255)\n";
    let mut project =
        new_in_memory_project(&[("scripts/commented.hks", commented_terminal)], &[]);
    let mut session = PropertySession::new().with_schema_bundles(vec![bundle]);
    let aura_addr = PropertyAddress::new(
        "scripts/commented.hks",
        TargetId::hks_invocation(stinger_key.clone(), 0..commented_terminal.trim_end().len()),
        PropertyPath::root_prop("aura"),
    );

    session
        .revert_to_default(&mut project, &aura_addr, &aura_prop, None, None)
        .expect("commented terminal composite Revert must succeed without overlapping comma patches");

    let out = project.documents["scripts/commented.hks"].source.clone();
    assert!(
        out.contains("/* green */"),
        "inline comment inside reverted run must survive, got: {out}"
    );
    assert!(
        !out.contains("255") && !out.contains("200") && !out.contains("120") && !out.contains("32"),
        "all 4 RGBA arguments must be genuinely omitted (never falling back to explicit default constants), got: {out}"
    );
    let parsed = hiraku_script::parse_program(&out).expect("reverted call must parse cleanly");
    if let hiraku_script::ast::Stmt::Expr(hiraku_script::ast::Expr {
        kind: hiraku_script::ast::ExprKind::Call { arguments, .. },
        ..
    }) = &parsed.statements[0]
    {
        assert_eq!(arguments.len(), 1, "only required `cue` arg should remain: {out}");
    } else {
        panic!("expected single Call statement: {out}");
    }
}

#[test]
fn p1_d_exclusive_group_resolves_last_source_peer_and_deduplicates_on_switch_or_revert() {
    let bundle = build_test_schema_bundle();
    let char_key = CallableKey::global(ScriptDomain::Story, "char");
    let vis_prop = PropertySchema::new("visibility", ValueDomain::String);
    let initial = "char(\"Hero\").tint(255, 255, 255, 255).hide().show()\n";

    let mut project = new_in_memory_project(&[("scripts/vis.hks", initial)], &[]);
    let mut session = PropertySession::new().with_schema_bundles(vec![bundle]);

    let vis_addr = PropertyAddress::new(
        "scripts/vis.hks",
        TargetId::hks_invocation(char_key.clone(), 0..initial.trim_end().len()),
        PropertyPath::exclusive_group("visibility"),
    );

    // 1. Engine last-wins order: `.hide().show()` has effective active member `"show"`.
    let snap = session.read(&project, &vis_addr, &vis_prop);
    assert_eq!(
        snap.value.effective_literal(),
        Some(&PropertyLiteral::unit_enum("show"))
    );

    // 2. Selecting `"hide"` MUST remove the earlier `.hide()` and replace final `.show()` -> single `.hide()`!
    session
        .commit(
            &mut project,
            &vis_addr,
            &vis_prop,
            LeafWrite::SelectVariant {
                variant: "hide".into(),
                payload: Vec::new(),
            },
            None,
            None,
        )
        .expect("select hide on .hide().show()");
    assert_eq!(
        project.documents["scripts/vis.hks"].source,
        "char(\"Hero\").tint(255, 255, 255, 255).hide()\n"
    );

    // 3. Reverting `ExclusiveGroup` on `.hide().show()` removes ALL peers in the group!
    assert!(project.apply_hks_source_edit("scripts/vis.hks", initial.into()));
    let rev_addr = PropertyAddress::new(
        "scripts/vis.hks",
        TargetId::hks_invocation(char_key, 0..initial.trim_end().len()),
        PropertyPath::exclusive_group("visibility"),
    );
    session
        .revert_to_default(&mut project, &rev_addr, &vis_prop, None, None)
        .expect("revert ExclusiveGroup with repeated peers");
    assert_eq!(
        project.documents["scripts/vis.hks"].source,
        "char(\"Hero\").tint(255, 255, 255, 255)\n"
    );
}

#[test]
fn p1_02_and_p1_05_required_channel_seeds_clamp_to_per_channel_policy_and_empty_required_string_synthesis_is_rejected() {
    let mut bundle = build_test_schema_bundle();
    let char_key = CallableKey::global(ScriptDomain::Story, "char");
    let rgb_policy = NumericPolicy {
        authoring: NumericRange {
            soft_min: Some(0.0),
            soft_max: Some(255.0),
            hard_min: Some(0.0),
            hard_max: Some(255.0),
            step: 1.0,
            precision: Some(0),
            unit: PropertyUnit::None,
        },
        runtime_contract: Some(NumericContract::bounded(0.0, 255.0)),
    };
    let alpha_ten_policy = NumericPolicy {
        authoring: NumericRange {
            soft_min: Some(0.0),
            soft_max: Some(10.0),
            hard_min: Some(0.0),
            hard_max: Some(10.0),
            step: 1.0,
            precision: Some(0),
            unit: PropertyUnit::None,
        },
        runtime_contract: Some(NumericContract::bounded(0.0, 10.0)),
    };

    let aura_prop = srgb_byte_color_schema("aura");
    let boost_prop = PropertySchema::new("boost", ValueDomain::Float);
    let mut mask_prop = PropertySchema::new("mask", ValueDomain::String);
    mask_prop.subtype = PropertySubType::AssetPath(hiraku_schema::AssetKind::Texture);
    let feather_prop = PropertySchema::new("feather", ValueDomain::Float);

    if let Some(char_inv) = bundle.invocations.iter_mut().find(|i| i.callable == char_key) {
        // 1. `.auraGrade(r, g, b, a, boost = 0.0)` where `a`'s Byte255 suggested_seed is `255.0`
        //    but its per-channel NumericPolicy restricts `a` to `0..=10`!
        char_inv.fluent_modifiers.push(FluentModifierSchema {
            method_name: "auraGrade".into(),
            receiver_type: "ActorBuilder".into(),
            return_type: "ActorBuilder".into(),
            label: "Aura Grade".into(),
            group: Some("Appearance".into()),
            doc: None,
            pinned: false,
            cardinality: FluentCardinality::Singleton,
            order: 50,
            is_terminal: false,
            is_statement_commit: false,
            preview: PreviewCapability::None,
            visible_when: None,
            enabled_when: None,
            active_when: None,
            overloads: vec![InvocationVariantSchema {
                signature: SignatureKey::new("ActorBuilder::auraGrade(Int,Int,Int,Int,Float)"),
                params: vec![
                    make_param(0, "r", "Int", ValueDomain::Int, ParameterOmission::Required),
                    make_param(1, "g", "Int", ValueDomain::Int, ParameterOmission::Required),
                    make_param(2, "b", "Int", ValueDomain::Int, ParameterOmission::Required),
                    make_param(3, "a", "Int", ValueDomain::Int, ParameterOmission::Required),
                    make_param(
                        4,
                        "boost",
                        "Float",
                        ValueDomain::Float,
                        ParameterOmission::DefaultConst(PropertyLiteral::float(0.0)),
                    ),
                ],
                projections: vec![
                    ProjectedProperty::new(
                        ArgProjection::Composite {
                            channels: vec![
                                hiraku_schema::ChannelProjection::new("R", ParamId::new(0), 255.0)
                                    .with_numeric(Some(rgb_policy.clone())),
                                hiraku_schema::ChannelProjection::new("G", ParamId::new(1), 255.0)
                                    .with_numeric(Some(rgb_policy.clone())),
                                hiraku_schema::ChannelProjection::new("B", ParamId::new(2), 255.0)
                                    .with_numeric(Some(rgb_policy)),
                                // Deliberately un-clamped Byte255 seed `255.0` against `0..=10` policy!
                                hiraku_schema::ChannelProjection::new("A", ParamId::new(3), 255.0)
                                    .with_numeric(Some(alpha_ten_policy)),
                            ],
                        },
                        aura_prop,
                    ),
                    ProjectedProperty::new(ArgProjection::single(ParamId::new(4)), boost_prop.clone()),
                ],
                return_type: "ActorBuilder".into(),
                doc: None,
            }],
        });

        // 2. `.dissolve(mask: String, feather: Float = 0.25)` where required `mask` has no valid seed!
        char_inv.fluent_modifiers.push(FluentModifierSchema {
            method_name: "dissolve".into(),
            receiver_type: "ActorBuilder".into(),
            return_type: "ActorBuilder".into(),
            label: "Dissolve".into(),
            group: Some("Timing".into()),
            doc: None,
            pinned: false,
            cardinality: FluentCardinality::Singleton,
            order: 64,
            is_terminal: false,
            is_statement_commit: false,
            preview: PreviewCapability::None,
            visible_when: None,
            enabled_when: None,
            active_when: None,
            overloads: vec![InvocationVariantSchema {
                signature: SignatureKey::new("ActorBuilder::dissolve(String,Float)"),
                params: vec![
                    make_param(0, "mask", "String", ValueDomain::String, ParameterOmission::Required),
                    make_param(
                        1,
                        "feather",
                        "Float",
                        ValueDomain::Float,
                        ParameterOmission::DefaultConst(PropertyLiteral::float(0.25)),
                    ),
                ],
                projections: vec![
                    ProjectedProperty::new(ArgProjection::single(ParamId::new(0)), mask_prop),
                    ProjectedProperty::new(
                        ArgProjection::single(ParamId::new(1)),
                        feather_prop.clone(),
                    ),
                ],
                return_type: "ActorBuilder".into(),
                doc: None,
            }],
        });
    }

    let initial = "char(\"akari\")\n";
    let mut project = new_in_memory_project(
        &[
            ("scripts/seed_ok.hks", initial),
            ("scripts/seed_dissolve.hks", initial),
        ],
        &[],
    );
    let mut session = PropertySession::new().with_schema_bundles(vec![bundle]);

    // Editing `boost` first synthesizes preceding required RGBA channels with `a` clamped to `10` (never `255`!)
    let boost_addr = PropertyAddress::new(
        "scripts/seed_ok.hks",
        TargetId::hks_invocation(char_key.clone(), 0..initial.trim_end().len()),
        PropertyPath::modifier("auraGrade").child_field("boost"),
    );
    session
        .commit(
            &mut project,
            &boost_addr,
            &boost_prop,
            LeafWrite::SetLiteral(PropertyLiteral::float(0.5)),
            None,
            None,
        )
        .expect("lazy edit boost clamping preceding alpha seed to 10");
    assert_eq!(
        project.documents["scripts/seed_ok.hks"].source,
        "char(\"akari\").auraGrade(255, 255, 255, 10, 0.5)\n"
    );

    // Editing `feather` first when required `mask` texture has no non-empty seed MUST refuse empty `""`!
    let feather_addr = PropertyAddress::new(
        "scripts/seed_dissolve.hks",
        TargetId::hks_invocation(char_key, 0..initial.trim_end().len()),
        PropertyPath::modifier("dissolve").child_field("feather"),
    );
    assert!(
        session
            .commit(
                &mut project,
                &feather_addr,
                &feather_prop,
                LeafWrite::SetLiteral(PropertyLiteral::float(0.5)),
                None,
                None,
            )
            .is_err(),
        "must reject synthesizing invalid empty `\"\"` texture path for required `mask`"
    );
    assert_eq!(project.documents["scripts/seed_dissolve.hks"].source, initial);
}

#[test]
fn p1_03_and_p2_comments_preceding_comma_survive_omission_and_multi_gap_sparse_channels_insert_cleanly() {
    let mut bundle = build_test_schema_bundle();
    let foo_key = CallableKey::global(ScriptDomain::Story, "foo");
    let stinger_key = CallableKey::global(ScriptDomain::Story, "triggerStinger");
    let aura_prop = srgb_byte_color_schema("aura");
    bundle.invocations.push(InvocationSchema {
        callable: stinger_key.clone(),
        display_name: "Trigger Stinger".into(),
        category: None,
        icon: None,
        doc: None,
        role: CallableRole::Ordinary,
        is_awaitable: false,
        is_statement_commit: true,
        preview: PreviewCapability::None,
        overloads: vec![InvocationVariantSchema {
            signature: SignatureKey::new("triggerStinger(String,Float,Int,Int,Int,Int,String)->Unit"),
            params: vec![
                make_param(0, "cue", "String", ValueDomain::String, ParameterOmission::Required),
                make_param(
                    1,
                    "intensity",
                    "Float",
                    ValueDomain::Float,
                    ParameterOmission::DefaultConst(PropertyLiteral::float(0.5)),
                ),
                make_param(
                    2,
                    "r",
                    "Int",
                    ValueDomain::Int,
                    ParameterOmission::DefaultConst(PropertyLiteral::int(255)),
                ),
                make_param(
                    3,
                    "g",
                    "Int",
                    ValueDomain::Int,
                    ParameterOmission::DefaultConst(PropertyLiteral::int(200)),
                ),
                make_param(
                    4,
                    "b",
                    "Int",
                    ValueDomain::Int,
                    ParameterOmission::DefaultConst(PropertyLiteral::int(120)),
                ),
                make_param(
                    5,
                    "a",
                    "Int",
                    ValueDomain::Int,
                    ParameterOmission::DefaultConst(PropertyLiteral::int(255)),
                ),
                make_param(
                    6,
                    "tag",
                    "String",
                    ValueDomain::String,
                    ParameterOmission::DefaultConst(PropertyLiteral::string("burst")),
                ),
            ],
            projections: vec![
                ProjectedProperty::new(
                    ArgProjection::single(ParamId::new(0)),
                    PropertySchema::new("cue", ValueDomain::String),
                ),
                ProjectedProperty::new(
                    ArgProjection::single(ParamId::new(1)),
                    PropertySchema::new("intensity", ValueDomain::Float),
                ),
                ProjectedProperty::new(
                    ArgProjection::composite_slice(
                        ParamId::new(2),
                        [("R", 255.0), ("G", 200.0), ("B", 120.0), ("A", 255.0)],
                    ),
                    aura_prop.clone(),
                ),
                ProjectedProperty::new(
                    ArgProjection::single(ParamId::new(6)),
                    PropertySchema::new("tag", ValueDomain::String),
                ),
            ],
            return_type: "Unit".into(),
            doc: None,
        }],
        fluent_modifiers: Vec::new(),
    });

    let foo_comment_src = "foo(1, 8 /* keep */, 9)\n";
    let foo_line_src = "foo(\n    1,\n    8, // keep line\n    9\n)\n";
    let stinger_comment_src =
        "triggerStinger(\"sfx/click\", 0.75, 32, 144, 240, 255 /* keep */, \"spark\")\n";
    let sparse_src = "triggerStinger(\"sfx/click\", g: 128)\n";

    let mut project = new_in_memory_project(
        &[
            ("scripts/foo_c.hks", foo_comment_src),
            ("scripts/foo_l.hks", foo_line_src),
            ("scripts/sting_c.hks", stinger_comment_src),
            ("scripts/sparse.hks", sparse_src),
        ],
        &[],
    );
    let mut session = PropertySession::new().with_schema_bundles(vec![bundle]);
    let b_schema = PropertySchema::new("b", ValueDomain::Int);

    // 1. Single-arg comment before comma: `foo(1, 8 /* keep */, 9)` -> `foo(1, /* keep */ c: 9)`!
    let b_addr = PropertyAddress::new(
        "scripts/foo_c.hks",
        TargetId::hks_invocation(foo_key.clone(), 0..foo_comment_src.trim_end().len()),
        PropertyPath::root_prop("b"),
    );
    session
        .revert_to_default(&mut project, &b_addr, &b_schema, None, None)
        .expect("revert b preserving /* keep */ before comma");
    assert_eq!(
        project.documents["scripts/foo_c.hks"].source,
        "foo(1, /* keep */ c: 9)\n"
    );

    // 2. Multiline `// keep line` comment: `c: 9` remains uncommented on the next line!
    let bl_addr = PropertyAddress::new(
        "scripts/foo_l.hks",
        TargetId::hks_invocation(foo_key, 0..foo_line_src.trim_end().len()),
        PropertyPath::root_prop("b"),
    );
    session
        .revert_to_default(&mut project, &bl_addr, &b_schema, None, None)
        .expect("revert b preserving // keep line");
    let bl_out = &project.documents["scripts/foo_l.hks"].source;
    assert!(bl_out.contains("// keep line\n"));
    assert!(bl_out.contains("c: 9"));
    assert!(hiraku_script::parse_program(bl_out).is_ok());

    // 3. Composite 4-channel comment before comma: `255 /* keep */, "spark"` -> `/* keep */ tag: "spark"`!
    let sting_addr = PropertyAddress::new(
        "scripts/sting_c.hks",
        TargetId::hks_invocation(stinger_key.clone(), 0..stinger_comment_src.trim_end().len()),
        PropertyPath::root_prop("aura"),
    );
    session
        .revert_to_default(&mut project, &sting_addr, &aura_prop, None, None)
        .expect("revert composite preserving /* keep */ before comma");
    assert_eq!(
        project.documents["scripts/sting_c.hks"].source,
        "triggerStinger(\"sfx/click\", 0.75, /* keep */ tag: \"spark\")\n"
    );

    // 4. §4.3 P2: Sparse multi-gap named channel insertion (`r` and `b` around existing `g: 128`)!
    let sparse_addr = PropertyAddress::new(
        "scripts/sparse.hks",
        TargetId::hks_invocation(stinger_key, 0..sparse_src.trim_end().len()),
        PropertyPath::root_prop("aura"),
    );
    session
        .commit(
            &mut project,
            &sparse_addr,
            &aura_prop,
            LeafWrite::SetChannels(ChannelEdit::rgba_bytes([32, 144, 240, 255], ChannelMask::RGB)),
            None,
            None,
        )
        .expect("multi-gap sparse RGB insertion around existing g: 128");
    assert_eq!(
        project.documents["scripts/sparse.hks"].source,
        "triggerStinger(\"sfx/click\", r: 32, g: 144, b: 240)\n"
    );
}
