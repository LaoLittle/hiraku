use super::types::{
    OperationCategory, ParamSpec, ParamValueKind, PresentationMeta, SignatureId, SignatureSpec,
    TypeRef,
};
use crate::icons::Icon;
use hiraku_engine::authoring::AssetHint;
use hiraku_schema::{
    ArgProjection, AssetKind, CallableRole, CatalogDomain, EnumSchemaRef, InvocationSchema,
    InvocationVariantSchema, ParamDecl, ParameterOmission as SchemaOmission, PluginSchemaBundle,
    PropertySchema, PropertySubType, ScopedCatalogQuery, ValueDomain,
};
use hiraku_script::{
    Argument, Block, BoundCall, BoundSlot, BuiltinId, BuiltinManifest, CallParamSpec,
    CallShapeSignature, ConstValue, ExprKind, ParameterOmission as CallOmission, ScriptType,
    ast::TypeExpr, bind_call_shape, split_call_arguments,
};

pub(super) fn source_type(source: &str, ty: &TypeExpr) -> TypeRef {
    TypeRef(ty.span.str_slice(source).trim().to_owned())
}

pub(super) fn native_type(ty: &ScriptType, manifest: &BuiltinManifest) -> String {
    use ScriptType as T;
    let show = |t: &ScriptType| native_type(t, manifest);
    let list = |items: &[ScriptType], sep| items.iter().map(show).collect::<Vec<_>>().join(sep);
    let name = |id| manifest.symbols().resolve(id).unwrap_or("Any");
    match ty {
        T::Named(id) | T::TypeParameter(id) => name(*id).to_owned(),
        T::Enum {
            name: id,
            arguments,
            ..
        }
        | T::Struct {
            name: id,
            arguments,
            ..
        } => {
            if arguments.is_empty() {
                name(*id).into()
            } else {
                format!("{}<{}>", name(*id), list(arguments, ", "))
            }
        }
        T::Optional(t) => format!("{}?", show(t)),
        T::List(t) => format!("[{}]", show(t)),
        T::Map(k, v) => format!("Map<{}, {}>", show(k), show(v)),
        T::TupleOf(items) => format!("({})", list(items, ", ")),
        T::Union(items) => list(items, " | "),
        T::Callable {
            receiver,
            parameters,
            result,
        } => {
            let prefix = receiver
                .as_ref()
                .map(|t| format!("{}.", show(t)))
                .unwrap_or_default();
            format!("{prefix}({}) -> {}", list(parameters, ", "), show(result))
        }
        T::Record(fields) | T::PartialRecord(fields) => {
            let fields = fields
                .iter()
                .map(|(n, t)| format!("{n}: {}", show(t)))
                .collect::<Vec<_>>()
                .join(", ");
            format!("{{{fields}}}")
        }
        T::Ellipsis => "...".into(),
        _ => format!("{ty:?}"),
    }
}

pub(super) fn humanize(name: &str) -> String {
    let mut out = String::new();
    let mut lower = false;
    for c in name.chars() {
        if matches!(c, '_' | '.' | ' ') {
            if !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
            lower = false;
            continue;
        }
        if lower && c.is_uppercase() {
            out.push(' ');
        }
        out.push(if out.is_empty() || out.ends_with(' ') {
            c.to_ascii_uppercase()
        } else {
            c
        });
        lower = c.is_lowercase();
    }
    out
}

pub(super) fn presentation_from_schema(
    callee: &str,
    schema: Option<&InvocationSchema>,
) -> PresentationMeta {
    use OperationCategory as C;
    let (category, icon, subtitle, accent_rgb) = match callee.split('.').next().unwrap_or_default()
    {
        "profile" => (
            C::Persistence,
            Icon::FileText,
            "Shared across all save slots",
            [178, 143, 242],
        ),
        "storage" => (
            C::SaveSlots,
            Icon::Save,
            "Playthrough checkpoints and saved progress",
            [93, 181, 217],
        ),
        "printer"
        | "say"
        | "sayLine"
        | "presentDialogue"
        | "sayWithReading"
        | "sayLineWithReading"
        | "presentDialogueWithReading" => (
            C::Dialogue,
            Icon::MessageSquare,
            "Dialogue and text display",
            [133, 195, 242],
        ),
        "bg" | "cg" | "scene" | "movie" => (
            C::Scene,
            Icon::Image,
            "Scene layers and visual effects",
            [90, 197, 158],
        ),
        "char" => (
            C::Character,
            Icon::User,
            "Character staging and performance",
            [248, 162, 183],
        ),
        "camera" => (
            C::Camera,
            Icon::Crosshair,
            "Framing and camera motion",
            [151, 149, 243],
        ),
        "stage" => (
            C::Stage,
            Icon::Box,
            "3D environments and animation",
            [127, 211, 206],
        ),
        "audio" | "bgm" | "voice" | "sfx" | "playback" => (
            C::Audio,
            Icon::Music,
            "Music, voices and sound effects",
            [248, 183, 123],
        ),
        "ui" | "screen" | "canvas" | "row" | "column" | "scrollable" | "image" | "spacer"
        | "term" | "button" | "text" | "close" => (
            C::Ui,
            Icon::LayoutPanelTop,
            "Screens, overlays and controls",
            [142, 182, 246],
        ),
        "story" | "choice" | "option" | "par" | "seq" => (
            C::StoryFlow,
            Icon::GitBranch,
            "Story navigation and player input",
            [221, 161, 242],
        ),
        "delay" | "clock" => (C::Timing, Icon::Clock, "Delays and timers", [237, 204, 124]),
        _ => (
            C::System,
            Icon::SlidersHorizontal,
            "Runtime utilities and settings",
            [158, 174, 195],
        ),
    };
    let fallback;
    let title = match callee {
        "profile.write" => "Write Persistent Profile",
        "profile.read" => "Read Persistent Profile",
        "storage.save" => "Save Slot",
        "storage.load" => "Load Slot",
        "storage.delete" => "Delete Slot",
        "storage.setSuspendSlot" => "Suspend Policy",
        "storage.exists" => "Check Slot Exists",
        "storage.thumbnail" => "Slot Thumbnail",
        "storage.problem" => "Slot Error",
        "storage.peekSlot" => "Preview Slot",
        "storage.details" => "Slot Details",
        "storage.saveTitled" => "Save Slot with Title",
        "storage.setComment" => "Set Slot Comment",
        "storage.copy" => "Copy Slot",
        "storage.move" => "Move Slot",
        "bg" => "Show Background",
        "cg" => "Show Illustration",
        "char" => "Character Staging",
        "scene.picture" => "Show Picture",
        "scene.curtain" => "Screen Curtain",
        "ui.mount" => "Mount UI Overlay",
        "ui.set" => "Bind UI Role",
        "ui.open" => "Open UI Screen",
        "ui.withRole" => "Override UI Role",
        "clock.countdown" => "Countdown Timer",
        "audio.volume" => "Audio Volume",
        "audio.stop" => "Stop Audio",
        "stage.open" => "Open 3D Stage",
        "bgm" => "Play Music",
        "sfx" => "Play Sound Effect",
        "voice" => "Play Voice",
        "movie" => "Play Movie",
        "movie.stop" => "Stop Movie",
        "printer.hide" => "Hide Dialogue Box",
        "printer.show" => "Show Dialogue Box",
        "printer.keep" => "Keep Dialogue",
        "printer.clear" => "Clear Dialogue",
        "printer.speed" => "Text Speed",
        "printer.waitForReveal" => "Wait for Text Reveal",
        "story.goto" => "Go to Script",
        "story.call" => "Call Script",
        "story.input" => "Input Policy",
        "story.withInput" => "Override Input Policy",
        "story.withClickSkip" => "Allow Click to Skip",
        "randomInt" => "Random Integer",
        "log" => "Write Log",
        "exit" => "Exit Application",
        _ => {
            if let Some(s) = schema
                && !s.display_name.trim().is_empty()
                && !s.display_name.contains('.')
            {
                s.display_name.as_str()
            } else {
                fallback = humanize(callee);
                &fallback
            }
        }
    }
    .to_owned();
    PresentationMeta {
        title,
        category,
        icon,
        subtitle,
        accent_rgb,
    }
}

pub fn subtype_to_asset_hint(subtype: &PropertySubType) -> AssetHint {
    match subtype {
        PropertySubType::AssetPath(kind) => match kind {
            AssetKind::Texture => AssetHint::Texture,
            AssetKind::Character => AssetHint::Character,
            AssetKind::Music => AssetHint::Music,
            AssetKind::Sfx => AssetHint::Sfx,
            AssetKind::Voice => AssetHint::Voice,
            AssetKind::Script => AssetHint::Script,
            AssetKind::Stage => AssetHint::Stage,
            AssetKind::Movie => AssetHint::Movie,
            AssetKind::Shader => AssetHint::Effect,
            AssetKind::Font | AssetKind::Model3d => AssetHint::None,
        },
        PropertySubType::ScopedCatalog(ScopedCatalogQuery::CharacterPose { .. }) => {
            AssetHint::CharacterPose
        }
        PropertySubType::ScopedCatalog(ScopedCatalogQuery::CharacterMotion { .. }) => {
            AssetHint::CharacterMotion
        }
        PropertySubType::CatalogSymbol(
            CatalogDomain::PostProcessEffect | CatalogDomain::ShaderEffect,
        ) => AssetHint::Effect,
        PropertySubType::CatalogSymbol(CatalogDomain::CharacterId) => AssetHint::Character,
        PropertySubType::CatalogSymbol(CatalogDomain::StageId) => AssetHint::Stage,
        _ => AssetHint::None,
    }
}

fn effective_property_subtype(prop: Option<&PropertySchema>) -> PropertySubType {
    let Some(p) = prop else {
        return PropertySubType::None;
    };
    if !matches!(p.subtype, PropertySubType::None) {
        return p.subtype.clone();
    }
    if let ValueDomain::Optional(inner) = &p.domain {
        return inner.subtype.clone();
    }
    PropertySubType::None
}

fn derive_param_value_kind(
    callee: &str,
    index: usize,
    domain: &ValueDomain,
    subtype: &PropertySubType,
    ty: &TypeRef,
    bundle: Option<&PluginSchemaBundle>,
) -> ParamValueKind {
    if matches!(
        subtype,
        PropertySubType::CatalogSymbol(CatalogDomain::ProfileKey)
    ) || matches!((callee, index), ("profile.read" | "profile.write", 0))
    {
        return ParamValueKind::ProfileKey;
    }
    if matches!((callee, index), ("storage.copy" | "storage.move", 0..=1))
        || (callee.starts_with("storage.") && index == 0)
    {
        return ParamValueKind::SaveSlot;
    }

    let raw_ty = ty.as_str().trim().trim_end_matches('?').trim();
    if raw_ty == "Duration" || matches!(subtype, PropertySubType::DurationSec { .. }) {
        return ParamValueKind::Duration;
    }

    match domain {
        ValueDomain::Bool => ParamValueKind::Bool,
        ValueDomain::Int => ParamValueKind::Int,
        ValueDomain::Float => ParamValueKind::Float,
        ValueDomain::Enum(er) => ParamValueKind::Enum(vec![er.0.clone()]),
        ValueDomain::Union { members } => {
            let mut enum_names = Vec::new();
            let mut all_enums = !members.is_empty();
            for m in members {
                if let ValueDomain::Enum(er) = &m.schema.domain {
                    if !enum_names.contains(&er.0) {
                        enum_names.push(er.0.clone());
                    }
                } else {
                    all_enums = false;
                }
            }
            if all_enums && !enum_names.is_empty() {
                ParamValueKind::Enum(enum_names)
            } else {
                ParamValueKind::Custom
            }
        }
        ValueDomain::Optional(inner) => {
            derive_param_value_kind(callee, index, &inner.domain, &inner.subtype, ty, bundle)
        }
        ValueDomain::Struct(sr) if raw_ty == "Actor" && sr.as_str() == "Actor" => {
            ParamValueKind::Handle(sr.0.clone())
        }
        ValueDomain::String => match raw_ty {
            "String" | "TextTemplate" | "Module" => ParamValueKind::String,
            "Any" => ParamValueKind::Any,
            other
                if bundle.is_some_and(|b| b.enums.contains_key(&EnumSchemaRef::from(other))) =>
            {
                ParamValueKind::Enum(vec![other.to_owned()])
            }
            other
                if !other.is_empty()
                    && !other.contains("->")
                    && !other.contains('<')
                    && !other.contains('|')
                    && !other.starts_with('{')
                    && other.len() > 1 =>
            {
                ParamValueKind::Handle(other.to_owned())
            }
            _ => ParamValueKind::Custom,
        },
        _ => match raw_ty {
            "Bool" => ParamValueKind::Bool,
            "Int" | "UInt" => ParamValueKind::Int,
            "Float" => ParamValueKind::Float,
            "Duration" => ParamValueKind::Duration,
            "String" => ParamValueKind::String,
            "Any" => ParamValueKind::Any,
            _ => ParamValueKind::Custom,
        },
    }
}

/// Builds a [`SignatureSpec`] and `requires_trailing_block` flag directly from an authoritative
/// [`InvocationSchema`] (retiring hardcoded callee/param-name tables; Astra §6.4–6.5, §9.2).
pub(super) fn signature_from_overloads(
    callee: &str,
    role: CallableRole,
    overloads: &[InvocationVariantSchema],
    type_parameters: Vec<String>,
    variadic: Option<TypeRef>,
    return_type_override: Option<TypeRef>,
    bundle: Option<&PluginSchemaBundle>,
) -> (SignatureSpec, bool) {
    // Receiver-scoped DSL closures (`ChoiceScope.() -> ()` on `choice`, `UiContainer.() -> ()` on
    // `screen`, etc.) keep their explicit callable parameter type so `hiraku_lsp` preserves the
    // implicit block receiver (`option(...)` inside `choice { ... }`), whereas zero-receiver
    // statement body wrappers (`story.withInput`, `story.withClickSkip`, `ui.withRole`, user
    // `@:role(.trailingBody)`) strip their trailing `() -> ()` block parameter.
    let has_receiver_closure = overloads.iter().any(|ov| {
        ov.params
            .iter()
            .any(|p| p.is_trailing_callable && p.type_name.contains(".("))
    });
    let requires_trailing_block = role == CallableRole::TrailingBody && !has_receiver_closure;
    let visible_param_count = |ov: &InvocationVariantSchema| -> usize {
        ov.params
            .iter()
            .filter(|p| !(requires_trailing_block && p.is_trailing_callable))
            .count()
    };

    let min_required = overloads
        .iter()
        .map(|ov| {
            let filtered: Vec<&ParamDecl> = ov
                .params
                .iter()
                .filter(|p| !(requires_trailing_block && p.is_trailing_callable))
                .collect();
            filtered
                .iter()
                .rposition(|p| p.omission.is_required())
                .map_or(0, |idx| idx + 1)
        })
        .min()
        .unwrap_or(0);
    let max_params = overloads.iter().map(visible_param_count).max().unwrap_or(0);

    let mut params = Vec::with_capacity(max_params);
    for idx in 0..max_params {
        let Some((owner_ov, pdecl)) = overloads.iter().find_map(|ov| {
            ov.params
                .iter()
                .filter(|p| !(requires_trailing_block && p.is_trailing_callable))
                .nth(idx)
                .map(|p| (ov, p))
        }) else {
            continue;
        };

        let single_prop = owner_ov
            .projections
            .iter()
            .find_map(|proj| match &proj.projection {
                ArgProjection::Single { param } if *param == pdecl.id => Some(&proj.property),
                _ => None,
            });
        let subtype = effective_property_subtype(single_prop);
        let asset_hint = subtype_to_asset_hint(&subtype);

        let name = if !pdecl.names.external_label.trim().is_empty() {
            pdecl.names.external_label.clone()
        } else {
            format!("arg{}", idx + 1)
        };
        let label = if !pdecl.names.display_label.trim().is_empty() {
            pdecl.names.display_label.clone()
        } else {
            humanize(&name)
        };
        let ty = TypeRef(pdecl.type_name.clone());
        let optional = pdecl.omission.is_omittable() || idx >= min_required;
        let nullable = matches!(pdecl.domain, ValueDomain::Optional(_))
            || pdecl.type_name.ends_with('?')
            || overloads.iter().any(|ov| {
                ov.params
                    .iter()
                    .filter(|p| !(requires_trailing_block && p.is_trailing_callable))
                    .nth(idx)
                    .is_some_and(|p| {
                        matches!(p.domain, ValueDomain::Optional(_)) || p.type_name.ends_with('?')
                    })
            });
        let kind = derive_param_value_kind(callee, idx, &pdecl.domain, &subtype, &ty, bundle);

        params.push(ParamSpec {
            name,
            label,
            kind,
            ty,
            asset_hint,
            optional,
            nullable,
        });
    }

    let return_type = return_type_override.unwrap_or_else(|| {
        overloads
            .first()
            .map(|ov| TypeRef(ov.return_type.clone()))
            .unwrap_or_else(|| TypeRef("Unit".into()))
    });

    (
        SignatureSpec {
            id: SignatureId(0),
            type_parameters,
            params,
            variadic,
            return_type,
        },
        requires_trailing_block,
    )
}

/// Minimal native fallback ONLY for non-invocation static members in `BuiltinManifest`
/// (contains zero hardcoded callee/param-name string tables).
pub(super) fn fallback_manifest_signature(
    manifest: &BuiltinManifest,
    id: BuiltinId,
    callee: &str,
) -> Option<SignatureSpec> {
    let sig = manifest.signature(id)?;
    if sig.receiver.is_some() {
        return None;
    }
    let meta = manifest.authoring_metadata(id);
    let variants = || std::iter::once(sig).chain(manifest.overloads(id).unwrap_or_default());
    let required = variants()
        .map(|s| {
            s.parameters
                .iter()
                .rposition(|t| !matches!(t, ScriptType::Optional(_)))
                .map_or(0, |i| i + 1)
        })
        .min()?;
    let count = variants().map(|s| s.parameters.len()).max()?;
    let mut params = Vec::with_capacity(count);
    for i in 0..count {
        let ty = variants().find_map(|s| s.parameters.get(i))?;
        let ty_ref = TypeRef(native_type(ty, manifest));
        let pmeta = meta.and_then(|m| m.parameters.get(i));
        let name = pmeta
            .map(|pm| pm.names.external_label.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("arg{}", i + 1));
        let label = pmeta
            .map(|pm| pm.names.display_label.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| humanize(&name));
        let kind = derive_param_value_kind(
            callee,
            i,
            &ValueDomain::String,
            &PropertySubType::None,
            &ty_ref,
            None,
        );
        params.push(ParamSpec {
            name,
            label,
            kind,
            ty: ty_ref,
            asset_hint: AssetHint::None,
            optional: i >= required,
            nullable: variants()
                .any(|s| matches!(s.parameters.get(i), Some(ScriptType::Optional(_)))),
        });
    }
    Some(SignatureSpec {
        id: SignatureId(0),
        type_parameters: sig
            .type_parameters()
            .iter()
            .filter_map(|sym| manifest.symbols().resolve(*sym).map(String::from))
            .collect(),
        params,
        variadic: sig
            .variadic
            .as_ref()
            .map(|t| TypeRef(native_type(t, manifest))),
        return_type: TypeRef(native_type(&sig.result, manifest)),
    })
}

/// Converts a schema [`InvocationVariantSchema`] into a [`CallShapeSignature`] for shared
/// compiler [`bind_call_shape`] binding (Astra §4.5).
pub fn call_shape_for_variant(variant: &InvocationVariantSchema) -> CallShapeSignature {
    let params = variant
        .params
        .iter()
        .map(|param| call_param_spec_from_decl(param))
        .collect();
    CallShapeSignature {
        params,
        is_variadic: false,
        variadic_accepts_callable: false,
        allow_labels: true,
    }
}

fn call_param_spec_from_decl(param: &ParamDecl) -> CallParamSpec {
    let omission = match &param.omission {
        SchemaOmission::Required => CallOmission::Required,
        SchemaOmission::DefaultConst(_) => CallOmission::DefaultConst(ConstValue::Null),
        SchemaOmission::ImplicitNone => CallOmission::ImplicitNone,
        SchemaOmission::NativeOmission => CallOmission::NativeOmission,
    };
    let accepts_callable = param.is_trailing_callable
        || param.type_name.contains("->")
        || param.type_name.contains("Function")
        || param.type_name == "Any";
    CallParamSpec {
        label: Some(param.names.external_label.clone()),
        omission,
        accepts_trailing_callable: accepts_callable,
    }
}

/// Binds AST call `arguments` and optional `trailing_block` against `invocation`'s overloads via
/// [`hiraku_script::call_binding::bind_call_shape`], preferring an overload whose literal argument
/// categories match formal parameter types when multiple arities tie.
pub fn bind_invocation_call<'inv, 'arg>(
    invocation: &'inv InvocationSchema,
    arguments: &'arg [Argument],
    trailing_block: Option<&'arg Block>,
) -> Option<(&'arg [Argument], &'inv InvocationVariantSchema, BoundCall)> {
    let (paren_args, trailing_syntax) = split_call_arguments(arguments, trailing_block);
    let mut fallback: Option<(&InvocationVariantSchema, BoundCall)> = None;
    for variant in &invocation.overloads {
        let sig = call_shape_for_variant(variant);
        if let Ok(bound) = bind_call_shape(&sig, paren_args, trailing_syntax) {
            if overload_literals_compatible(variant, &bound, paren_args) {
                return Some((paren_args, variant, bound));
            }
            if fallback.is_none() {
                fallback = Some((variant, bound));
            }
        }
    }
    let (variant, bound) = fallback?;
    Some((paren_args, variant, bound))
}

fn overload_literals_compatible(
    variant: &InvocationVariantSchema,
    bound: &BoundCall,
    paren_args: &[Argument],
) -> bool {
    for (idx, slot) in bound.slots.iter().enumerate() {
        let BoundSlot::Explicit {
            source_arg_index, ..
        } = slot
        else {
            continue;
        };
        let Some(arg) = paren_args.get(*source_arg_index) else {
            continue;
        };
        let Some(param) = variant.params.get(idx) else {
            continue;
        };
        let base_type = param.type_name.trim_end_matches('?');
        match &arg.value.kind {
            ExprKind::String { .. }
                if matches!(base_type, "Int" | "UInt" | "Float" | "Duration" | "Bool") =>
            {
                return false;
            }
            ExprKind::Duration(_) if base_type != "Duration" && base_type != "Any" => {
                return false;
            }
            ExprKind::Number { .. } | ExprKind::Integer(_)
                if matches!(base_type, "Duration" | "String" | "Bool") =>
            {
                return false;
            }
            _ => {}
        }
    }
    true
}
