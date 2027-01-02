//! Structured AST model, authoritative Bevy/Taffy preview geometry, and lossless editors for
//! Hiraku 0.5.0 UI component documents (`ui/*.hks`).
//!
//! Parses any UI `.hks` file via `hiraku_script::parse_program`, extracts its module outline
//! (imports, module `global var`/`let` state, helper functions, and all exported `global fn` UI
//! entry points), walks its 0.5.0 visual widget hierarchy (`box`, `column`, `row`, `grid`,
//! `scroll`, `image`, `text`, `button`, `choiceOptions`, `slider`, `toggle`, `checkbox`,
//! `textInput`, `progress`, `spacer`, plus structural `if`/`else`/`while` blocks), solves
//! authoritative preview rectangles via Bevy 0.20 / Taffy 0.14 (`UiSurface`), tracks
//! last-write-wins `EffectivePropertyOwners`, and routes canvas move/resize edits through
//! `HksSourceBackend`.

use std::hash::{BuildHasher, Hash, Hasher};
use std::ops::Range;
use std::sync::LazyLock;

use hiraku_schema::{
    ArgProjection, AssetKind, CallableKey, CallableRole, ColorEncoding, DimensionUnit,
    DimensionValue, ExpressionMode, FluentModifierSchema, InvocationSchema,
    InvocationVariantSchema, NumericLiteral, NumericPolicy, NumericRange, ParamDecl, ParamId,
    ParamNames, ParameterOmission, PluginSchemaBundle, PreviewCapability, ProjectedProperty,
    PropertyLiteral, PropertySchema, PropertySubType, ScriptDomain, SignatureKey, UiMeta,
    ValueDomain,
};
use hiraku_script::{
    Span,
    ast::{Block, Expr, ExprKind, Stmt, TypeExpr, TypeExprKind},
    cst::SyntaxTree,
};

pub use super::ui_preview_layout::{
    AxisPropertyOwner, EffectivePropertyOwners, FlowMainAxis, PositionPropertyOwner,
    SizeAxisOwnerKind, UiAbsolutePositionSpec, UiAlign, UiAnchor, UiJustify, UiNodeLayoutSpec,
    UiPaddingSpec, UiPreviewEnvironment, UiScrollAxis, apply_canvas_move_via_hks,
    apply_canvas_move_via_hks_in_entry, apply_canvas_move_via_hks_in_entry_with_env,
    apply_canvas_resize_via_hks, apply_canvas_resize_via_hks_in_entry,
    apply_canvas_resize_via_hks_in_entry_with_env, convert_widget_to_absolute_placement,
    convert_widget_to_absolute_placement_in_entry,
    convert_widget_to_absolute_placement_in_entry_with_env, solve_ui_preview_layout,
    solve_ui_preview_layout_with_env, weighted_main_axis,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiWidgetKind {
    Box,
    Column,
    Row,
    Grid,
    Image,
    Text,
    Button,
    ChoiceOptions,
    Slider,
    Toggle,
    Checkbox,
    TextInput,
    Scroll,
    Progress,
    Spacer,
    IfBranch,
    ElseBranch,
    LoopBlock,
    Custom,
}

impl UiWidgetKind {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Box => "Box",
            Self::Column => "Column",
            Self::Row => "Row",
            Self::Grid => "Grid",
            Self::Image => "Image",
            Self::Text => "Text",
            Self::Button => "Button",
            Self::ChoiceOptions => "ChoiceOptions",
            Self::Slider => "Slider",
            Self::Toggle => "Toggle",
            Self::Checkbox => "Checkbox",
            Self::TextInput => "TextInput",
            Self::Scroll => "Scroll",
            Self::Progress => "Progress",
            Self::Spacer => "Spacer",
            Self::IfBranch => "If",
            Self::ElseBranch => "Else",
            Self::LoopBlock => "While",
            Self::Custom => "Widget",
        }
    }

    pub fn is_container(self) -> bool {
        matches!(
            self,
            Self::Box
                | Self::Column
                | Self::Row
                | Self::Grid
                | Self::Button
                | Self::ChoiceOptions
                | Self::Scroll
                | Self::Toggle
                | Self::IfBranch
                | Self::ElseBranch
                | Self::LoopBlock
        )
    }

    pub fn is_flow_container(self) -> bool {
        matches!(
            self,
            Self::Column | Self::Row | Self::Grid | Self::Scroll | Self::ChoiceOptions
        )
    }

    pub fn is_control_flow(self) -> bool {
        matches!(self, Self::IfBranch | Self::ElseBranch | Self::LoopBlock)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiInsertWidgetKind {
    Box,
    Column,
    Row,
    Grid,
    Scroll,
    Image,
    Text,
    Button,
    ImageButton,
    Slider,
    Toggle,
    Checkbox,
    Progress,
    TextInput,
    Spacer,
    ChoiceOptions,
    IfBlock,
    WhileLoop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiScreenTemplate {
    Dialogue,
    Choice,
    Title,
    Menu,
    Save,
    Load,
    History,
    Settings,
    Overlay,
}

impl UiScreenTemplate {
    pub fn default_path(self) -> &'static str {
        match self {
            Self::Dialogue => "ui/dialogue.hks",
            Self::Choice => "ui/choice.hks",
            Self::Title => "ui/title.hks",
            Self::Menu => "ui/menu.hks",
            Self::Save => "ui/save.hks",
            Self::Load => "ui/load.hks",
            Self::History => "ui/history.hks",
            Self::Settings => "ui/settings.hks",
            Self::Overlay => "ui/overlay.hks",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Dialogue => "Dialogue",
            Self::Choice => "Choice",
            Self::Title => "Title",
            Self::Menu => "Menu",
            Self::Save => "Save",
            Self::Load => "Load",
            Self::History => "History",
            Self::Settings => "Settings",
            Self::Overlay => "Overlay",
        }
    }
}

// ---------------------------------------------------------------------------
// `SchemaDomain::Ui` (`ScriptDomain::Ui`) Schema-Driven Modifier & Widget Catalog
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum UiModifierCategory {
    #[default]
    Layout,
    Style,
    Typography,
    State,
    Events,
    Animation,
    Screen,
}

impl UiModifierCategory {
    pub fn all() -> &'static [Self] {
        &[
            Self::Layout,
            Self::Style,
            Self::Typography,
            Self::State,
            Self::Events,
            Self::Animation,
            Self::Screen,
        ]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Layout => "Layout",
            Self::Style => "Style",
            Self::Typography => "Type",
            Self::State => "State",
            Self::Events => "Events",
            Self::Animation => "Anim",
            Self::Screen => "Screen",
        }
    }

    const fn sort_rank(self) -> u8 {
        match self {
            Self::Layout => 0,
            Self::Style => 1,
            Self::Typography => 2,
            Self::State => 3,
            Self::Events => 4,
            Self::Animation => 5,
            Self::Screen => 6,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct UiModifierSpec {
    pub method: &'static str,
    pub label: &'static str,
    pub group: &'static str,
    pub category: UiModifierCategory,
    pub role: CallableRole,
    pub is_block: bool,
    pub is_zero_arg: bool,
    pub pinned: bool,
    pub order: i32,
    pub color_encoding: Option<ColorEncoding>,
    pub numeric_range: Option<NumericRange>,
    pub default_syntax: &'static str,
    pub description: &'static str,
}

static UI_RAW_SCHEMA_BUNDLE: LazyLock<PluginSchemaBundle> =
    LazyLock::new(|| hiraku_engine::authoring::universal_schema_bundle(ScriptDomain::Ui));

fn leak_ui_catalog_str(s: String) -> &'static str {
    if s.is_empty() {
        ""
    } else {
        Box::leak(s.into_boxed_str())
    }
}

/// Returns the raw built-in [`PluginSchemaBundle`] directly from
/// `hiraku_engine::authoring::universal_schema_bundle(ScriptDomain::Ui)`.
pub fn ui_raw_universal_schema_bundle() -> &'static PluginSchemaBundle {
    &UI_RAW_SCHEMA_BUNDLE
}

/// Returns the authoritative `ScriptDomain::Ui` [`PluginSchemaBundle`] used by the UI Editor,
/// sourced 100% directly from `hiraku_engine::authoring::universal_schema_bundle(ScriptDomain::Ui)`
/// with zero editor-side numeric or seed divergence.
pub fn ui_universal_schema_bundle() -> &'static PluginSchemaBundle {
    &UI_RAW_SCHEMA_BUNDLE
}

/// Resolves the exact built-in `ScriptDomain::Ui` constructor [`InvocationSchema`] for `callee`
/// without alias fallback.
pub fn ui_exact_widget_invocation_schema(callee: &str) -> Option<&'static InvocationSchema> {
    let key = CallableKey::global(ScriptDomain::Ui, callee);
    ui_universal_schema_bundle()
        .invocation(&key)
        .filter(|inv| inv.overloads.iter().any(|ov| ov.return_type == "UiNode"))
}

/// Resolves the `ScriptDomain::Ui` widget constructor [`InvocationSchema`] for `callee`
/// (supporting project helper alias `"art"` -> `"image"`).
pub fn ui_widget_invocation_schema(callee: &str) -> Option<&'static InvocationSchema> {
    if let Some(exact) = ui_exact_widget_invocation_schema(callee) {
        return Some(exact);
    }
    let alias = match callee {
        "art" => "image",
        _ => return None,
    };
    ui_exact_widget_invocation_schema(alias)
}

/// Returns `true` when `callee` is declared with [`CallableRole::ContentBuilder`] in
/// `universal_schema_bundle(ScriptDomain::Ui)` (`box`, `column`, `row`, `grid`,
/// `scroll`, `button`, `toggle`, `choiceOptions`).
pub fn ui_widget_is_content_builder(callee: &str) -> bool {
    ui_widget_invocation_schema(callee)
        .is_some_and(|inv| inv.role == CallableRole::ContentBuilder)
}

/// Resolves the `UiNode` receiver method [`InvocationSchema`] for `method` from
/// `universal_schema_bundle(ScriptDomain::Ui)`.
pub fn ui_modifier_invocation_schema(method: &str) -> Option<&'static InvocationSchema> {
    let key = CallableKey::method(ScriptDomain::Ui, "UiNode", method);
    ui_universal_schema_bundle().invocation(&key)
}

/// Resolves the [`FluentModifierSchema`] for `method` (preferring `widget_callee`'s constructor
/// schema when supplied, else searching across all `UiNode` constructors in `ScriptDomain::Ui`).
pub fn ui_fluent_modifier_schema(
    widget_callee: Option<&str>,
    method: &str,
) -> Option<&'static FluentModifierSchema> {
    if let Some(callee) = widget_callee
        && let Some(inv) = ui_widget_invocation_schema(callee)
        && let Some(fm) = inv.fluent_modifier(method)
    {
        return Some(fm);
    }
    ui_universal_schema_bundle()
        .invocations
        .iter()
        .filter(|inv| {
            inv.callable.domain == ScriptDomain::Ui
                && inv.callable.receiver_type.is_none()
                && inv.overloads.iter().any(|ov| ov.return_type == "UiNode")
        })
        .find_map(|inv| inv.fluent_modifier(method))
}

/// Returns `true` when `method` is applicable to `widget_callee` according to
/// `universal_schema_bundle(ScriptDomain::Ui)`'s reachable `fluent_modifiers`.
pub fn ui_modifier_applies_to_widget(widget_callee: &str, method: &str) -> bool {
    ui_widget_invocation_schema(widget_callee)
        .map(|inv| inv.fluent_modifier(method).is_some())
        .unwrap_or_else(|| ui_modifier_invocation_schema(method).is_some())
}

/// Returns `Some(ColorEncoding)` (specifically `ColorEncoding::Float01` for `0.0..=1.0` sRGB UI
/// modifiers `.surface`, `.hoveredSurface`, `.color`, `.overlay`, `.tint`) directly from
/// `universal_schema_bundle(ScriptDomain::Ui)`, replacing hardcoded `is_ui_color_modifier_method`.
pub fn ui_modifier_color_encoding(method: &str) -> Option<ColorEncoding> {
    let inv = ui_modifier_invocation_schema(method)?;
    inv.overloads
        .iter()
        .flat_map(|ov| &ov.projections)
        .find_map(|proj| match &proj.property.subtype {
            PropertySubType::ColorSrgb { encoding, .. }
            | PropertySubType::ColorLinear { encoding, .. } => Some(*encoding),
            _ if proj.property.domain == ValueDomain::Color => Some(ColorEncoding::Float01),
            _ => None,
        })
}

/// Returns the authoritative [`NumericPolicy`] (soft/hard [`NumericRange`] + optional
/// [`NumericContract`]) for `method` directly from `universal_schema_bundle(ScriptDomain::Ui)`,
/// replacing hardcoded `ui_modifier_number_constraints_for_method`.
pub fn ui_modifier_numeric_policy(method: &str) -> Option<NumericPolicy> {
    let inv = ui_modifier_invocation_schema(method)?;
    inv.overloads
        .iter()
        .flat_map(|ov| &ov.projections)
        .find_map(|proj| proj.property.numeric)
}

fn ui_param_is_callable(param: &ParamDecl) -> bool {
    param.is_trailing_callable || param.type_name.contains("-> Unit")
}

/// Returns `true` when a `FluentModifierSchema` requires a trailing callback or content-builder
/// block (`{ ... }`), e.g. `.onClick`, `.hovered`, `.pressed`, `.checked`, `.onChange`, `.onCommit`,
/// `.onBack`, `.onShortcut`.
pub fn ui_modifier_requires_trailing_block(method: &str) -> bool {
    let Some(inv) = ui_modifier_invocation_schema(method) else {
        return false;
    };
    matches!(
        inv.role,
        CallableRole::ContentBuilder | CallableRole::EventHandler | CallableRole::TrailingBody
    ) || inv
        .overloads
        .iter()
        .any(|ov| ov.params.iter().any(ui_param_is_callable))
}

/// Encodes a plain string as a double-quoted HKS string literal (`"..."`), escaping backslashes,
/// quotes, control characters, and `${` (`\${`) so literal strings can never inject executable
/// HKS string interpolation expressions.
pub fn encode_hks_ui_string_literal(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 4);
    out.push('"');
    let bytes = raw.as_bytes();
    let mut idx = 0usize;
    while idx < bytes.len() {
        if bytes[idx] == b'$' && bytes.get(idx + 1) == Some(&b'{') {
            out.push_str("\\${");
            idx += 2;
            continue;
        }
        let ch = raw[idx..].chars().next().unwrap();
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0' => out.push_str("\\0"),
            other => out.push(other),
        }
        idx += ch.len_utf8();
    }
    out.push('"');
    out
}

/// Computes a declaration-and-authoring-metadata fingerprint for a UI `.hks` document that covers
/// every top-level function/struct/enum/type/global declaration's preceding `///` doc comments,
/// `@:...` attributes, parameter `@:...` attributes, parameter `= const` default expressions,
/// return types, and `global struct` field attributes/defaults — while completely ignoring
/// function `{ ... }` body statement edits so widget/modifier scrubs never bump `form_generation`.
pub fn hash_ui_document_schema_surface(source: &str, outline: &UiModuleOutline) -> u64 {
    let mut hasher = foldhash::fast::FixedState::with_seed(0).build_hasher();
    let tree = SyntaxTree::parse(source);
    if let Some(program) = tree.ast.as_ref()
        && tree.errors.is_empty()
    {
        let mut prev_end = program.module.as_ref().map_or(0usize, |m| {
            "module".hash(&mut hasher);
            m.name.hash(&mut hasher);
            m.span.end
        });
        for stmt in &program.statements {
            match stmt {
                Stmt::Function { body, span, .. } => {
                    let header_end = body.span.start.min(source.len());
                    let start = prev_end.min(header_end);
                    "fn_hdr".hash(&mut hasher);
                    source[start..header_end].trim().hash(&mut hasher);
                    prev_end = span.end.min(source.len());
                }
                Stmt::Struct { span, .. }
                | Stmt::Enum { span, .. }
                | Stmt::TypeAlias { span, .. }
                | Stmt::Protocol { span, .. }
                | Stmt::Global { span, .. } => {
                    let end = span.end.min(source.len());
                    let start = prev_end.min(end);
                    "decl".hash(&mut hasher);
                    source[start..end].trim().hash(&mut hasher);
                    prev_end = end;
                }
                Stmt::Property {
                    getter,
                    setter,
                    span,
                    ..
                } => {
                    let header_end = getter.span.start.min(source.len());
                    let start = prev_end.min(header_end);
                    "prop".hash(&mut hasher);
                    source[start..header_end].trim().hash(&mut hasher);
                    setter.is_some().hash(&mut hasher);
                    prev_end = span.end.min(source.len());
                }
                Stmt::Extend { methods, span, .. } => {
                    let first_method_start = methods
                        .first()
                        .map_or(span.end, |m| stmt_full_span_start(m))
                        .min(source.len());
                    let start = prev_end.min(first_method_start);
                    "extend".hash(&mut hasher);
                    source[start..first_method_start].trim().hash(&mut hasher);
                    let mut m_prev = first_method_start;
                    for m in methods {
                        if let Stmt::Function {
                            body, span: mspan, ..
                        } = m
                        {
                            let h_end = body.span.start.min(source.len());
                            let m_start = m_prev.min(h_end);
                            source[m_start..h_end].trim().hash(&mut hasher);
                            m_prev = mspan.end.min(source.len());
                        }
                    }
                    prev_end = span.end.min(source.len());
                }
                other => {
                    prev_end = stmt_full_span_end(other).min(source.len());
                }
            }
        }
        return hasher.finish();
    }

    // Fallback when `source` has an in-progress syntax error while typing.
    "fallback_outline".hash(&mut hasher);
    for entry in &outline.entries {
        entry.name.hash(&mut hasher);
        for p in &entry.params {
            p.name.hash(&mut hasher);
            p.ty_raw.hash(&mut hasher);
        }
        for cp in &entry.context_params {
            cp.name.hash(&mut hasher);
            cp.ty_raw.hash(&mut hasher);
        }
        entry.modal_param_name.hash(&mut hasher);
        entry.modal_props_type.hash(&mut hasher);
        entry.close_return_type.hash(&mut hasher);
    }
    for helper in &outline.helpers {
        helper.exported.hash(&mut hasher);
        helper.name.hash(&mut hasher);
        for p in &helper.params {
            p.name.hash(&mut hasher);
            p.ty_raw.hash(&mut hasher);
        }
        helper.return_type_raw.hash(&mut hasher);
    }
    hasher.finish()
}

fn stmt_full_span_start(stmt: &Stmt) -> usize {
    match stmt {
        Stmt::Function {
            attributes, span, ..
        }
        | Stmt::Struct {
            attributes, span, ..
        }
        | Stmt::Enum {
            attributes, span, ..
        } => attributes.first().map_or(span.start, |a| a.span.start),
        Stmt::Return { span, .. }
        | Stmt::Property { span, .. }
        | Stmt::Extend { span, .. }
        | Stmt::Protocol { span, .. }
        | Stmt::TypeAlias { span, .. }
        | Stmt::Let { span, .. }
        | Stmt::LetTuple { span, .. }
        | Stmt::LetDestructure { span, .. }
        | Stmt::Global { span, .. }
        | Stmt::Assign { span, .. }
        | Stmt::While { span, .. }
        | Stmt::WhileLet { span, .. }
        | Stmt::Break { span }
        | Stmt::Continue { span } => span.start,
        Stmt::Expr(e) => e.span.start,
    }
}

fn stmt_full_span_end(stmt: &Stmt) -> usize {
    match stmt {
        Stmt::Return { span, .. }
        | Stmt::Property { span, .. }
        | Stmt::Extend { span, .. }
        | Stmt::Protocol { span, .. }
        | Stmt::Enum { span, .. }
        | Stmt::Struct { span, .. }
        | Stmt::TypeAlias { span, .. }
        | Stmt::Function { span, .. }
        | Stmt::Let { span, .. }
        | Stmt::LetTuple { span, .. }
        | Stmt::LetDestructure { span, .. }
        | Stmt::Global { span, .. }
        | Stmt::Assign { span, .. }
        | Stmt::While { span, .. }
        | Stmt::WhileLet { span, .. }
        | Stmt::Break { span }
        | Stmt::Continue { span } => span.end,
        Stmt::Expr(e) => e.span.end,
    }
}

/// Harvests a dynamic [`PluginSchemaBundle`] for the active UI `.hks` document, combining
/// `harvest_script_module_schemas(ScriptDomain::Ui, source)` with `InvocationSchema`s for any
/// local private `fn <helper>(...) -> UiNode` declarations in `outline.helpers` (including their
/// `@:...` attributes, `///` doc comments, and `= const` parameter defaults) so local helpers
/// (such as `fn art(tex: String) -> UiNode`) are also inspectable via `PropertySession`.
pub fn harvest_ui_document_schema_bundle(
    source: &str,
    outline: &UiModuleOutline,
) -> PluginSchemaBundle {
    let mut bundle =
        hiraku_engine::authoring::harvest_script_module_schemas(ScriptDomain::Ui, source);
    let universal_mods: Vec<FluentModifierSchema> = ui_exact_widget_invocation_schema("image")
        .map(|inv| inv.fluent_modifiers.clone())
        .unwrap_or_default();

    // Also harvest private top-level `fn <helper>(...)` declarations through the engine's
    // `harvest_script_module_schemas` by promoting their headers to `global fn` stubs so `@:range`,
    // `@:asset`, `@:tooltip`, `///` docs, and `= const` defaults are preserved identically!
    let tree = SyntaxTree::parse(source);
    if let Some(program) = tree.ast.as_ref() {
        let mut private_stubs = String::new();
        let mut prev_end = program.module.as_ref().map_or(0usize, |m| m.span.end);
        for stmt in &program.statements {
            if let Stmt::Function {
                exported: false,
                name,
                body,
                ..
            } = stmt
            {
                let key = CallableKey::global(ScriptDomain::Ui, name.clone());
                if ui_exact_widget_invocation_schema(name).is_none()
                    && bundle.invocation(&key).is_none()
                {
                    let h_end = body.span.start.min(source.len());
                    let h_start = prev_end.min(h_end);
                    let raw_header = &source[h_start..h_end];
                    if let Some(fn_pos) = find_standalone_fn_keyword(raw_header) {
                        private_stubs.push_str(&raw_header[..fn_pos]);
                        private_stubs.push_str("global ");
                        private_stubs.push_str(&raw_header[fn_pos..]);
                        private_stubs.push_str(" {}\n");
                    }
                }
            }
            prev_end = stmt_full_span_end(stmt).min(source.len());
        }
        if !private_stubs.is_empty() {
            let private_bundle = hiraku_engine::authoring::harvest_script_module_schemas(
                ScriptDomain::Ui,
                &private_stubs,
            );
            for inv in private_bundle.invocations {
                if ui_exact_widget_invocation_schema(&inv.callable.public_name).is_none()
                    && bundle.invocation(&inv.callable).is_none()
                {
                    bundle.invocations.push(inv);
                }
            }
        }
    }

    for helper in &outline.helpers {
        if helper
            .return_type_raw
            .as_deref()
            .is_none_or(|rt| rt.trim() != "UiNode")
        {
            continue;
        }
        let key = CallableKey::global(ScriptDomain::Ui, helper.name.clone());
        if ui_exact_widget_invocation_schema(&helper.name).is_some()
            || bundle.invocation(&key).is_some()
        {
            continue;
        }
        let mut params = Vec::with_capacity(helper.params.len());
        let mut projections = Vec::with_capacity(helper.params.len());
        for (idx, p) in helper.params.iter().enumerate() {
            let ty_str = p.ty_raw.as_deref().unwrap_or("Any").trim();
            let (dom, sub) = match ty_str {
                "Bool" => (ValueDomain::Bool, PropertySubType::None),
                "Int" => (ValueDomain::Int, PropertySubType::None),
                "Float" => (ValueDomain::Float, PropertySubType::None),
                "String" if p.name.contains("tex") || p.name.contains("img") || p.name.contains("path") => {
                    (ValueDomain::String, PropertySubType::AssetPath(AssetKind::Texture))
                }
                _ => (ValueDomain::String, PropertySubType::None),
            };
            let pid = ParamId(idx as u16);
            let mut prop = PropertySchema::new(p.name.clone(), dom.clone());
            prop.subtype = sub;
            prop.meta = UiMeta {
                label: p.name.clone(),
                order: (idx as i32) * 2 + 10,
                allow_driver: true,
                expression_modes: vec![ExpressionMode::Immediate],
                preview: PreviewCapability::LocalOnly,
                ..UiMeta::default()
            };
            params.push(ParamDecl {
                id: pid,
                names: ParamNames::new(p.name.clone(), p.name.clone(), p.name.clone()),
                type_name: ty_str.to_owned(),
                domain: dom,
                omission: ParameterOmission::Required,
                expression_modes: vec![ExpressionMode::Immediate],
                is_trailing_callable: false,
            });
            projections.push(ProjectedProperty::new(ArgProjection::single(pid), prop));
        }
        let sig_params = params
            .iter()
            .map(|p| p.type_name.as_str())
            .collect::<Vec<_>>()
            .join(",");
        bundle.invocations.push(InvocationSchema {
            callable: key,
            display_name: helper.name.clone(),
            category: Some("Helpers".into()),
            icon: None,
            doc: None,
            role: CallableRole::Ordinary,
            is_awaitable: false,
            is_statement_commit: false,
            preview: PreviewCapability::LocalOnly,
            overloads: vec![InvocationVariantSchema {
                signature: SignatureKey::new(format!("{}({sig_params})->UiNode", helper.name)),
                params,
                projections,
                return_type: "UiNode".into(),
                doc: None,
            }],
            fluent_modifiers: universal_mods.clone(),
        });
    }

    for inv in &mut bundle.invocations {
        if inv.callable.receiver_type.is_none()
            && inv.overloads.iter().any(|ov| ov.return_type == "UiNode")
            && inv.fluent_modifiers.is_empty()
        {
            inv.fluent_modifiers = universal_mods.clone();
        }
    }
    bundle
}

fn find_standalone_fn_keyword(header: &str) -> Option<usize> {
    let bytes = header.as_bytes();
    let mut i = 0usize;
    while i + 2 <= bytes.len() {
        if &bytes[i..i + 2] == b"fn" {
            let prev_ok = i == 0 || !is_ident_byte(bytes[i - 1]);
            let next_ok = i + 2 < bytes.len() && bytes[i + 2].is_ascii_whitespace();
            if prev_ok && next_ok {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn classify_schema_modifier_category(
    _bundle: &PluginSchemaBundle,
    inv: &InvocationSchema,
    fluent: Option<&FluentModifierSchema>,
) -> UiModifierCategory {
    let method = inv.callable.public_name.as_str();
    let group = fluent
        .and_then(|f| f.group.as_deref())
        .or(inv.category.as_deref())
        .unwrap_or("Properties");

    if inv.role == CallableRole::EventHandler
        || inv.overloads.iter().any(|ov| {
            ov.params
                .iter()
                .any(|p| ui_param_is_callable(p) && inv.role != CallableRole::ContentBuilder)
        })
    {
        return UiModifierCategory::Events;
    }
    if inv.role == CallableRole::ContentBuilder || group == "Content" {
        return UiModifierCategory::State;
    }
    match group {
        "Layout" => return UiModifierCategory::Layout,
        "Appearance" => return UiModifierCategory::Style,
        "Typography" => return UiModifierCategory::Typography,
        "Interaction" => return UiModifierCategory::Style,
        _ => {}
    }

    // Check if every parameter is animation/timing related (`Duration`, `Easing`, `UiTransition`,
    // `UiKeyframe`, `AnimationPhase`) or zero-arg animation presets.
    let is_anim_param = inv.overloads.iter().any(|ov| {
        ov.params.iter().any(|p| {
            p.type_name.contains("Duration")
                || p.type_name.contains("Easing")
                || p.type_name.contains("Transition")
                || p.type_name.contains("Keyframe")
                || p.type_name.contains("AnimationPhase")
        })
    }) || matches!(
        method,
        "repeatKeyframes" | "repeatForever" | "spin" | "pulse" | "bob" | "track"
    );
    if is_anim_param {
        return UiModifierCategory::Animation;
    }

    // Root-only screen/mount metadata modifiers (Hiraku 0.5.0 P0-5).
    if matches!(
        method,
        "overlay"
            | "overlayOrder"
            | "onBack"
            | "dismissible"
            | "pauseScene"
            | "pauseTimers"
            | "onAdvance"
            | "onUpdate"
            | "onShortcut"
            | "horizontalFocus"
            | "confirmOnFaces"
            | "after"
            | "allowOverlay"
            | "viewport"
            | "safeArea"
            | "onTwoFingerTap"
            | "onThreeFingerPress"
            | "onSwipeLeft"
            | "onSwipeRight"
            | "onSwipeUp"
            | "onSwipeDown"
            | "transition"
            | "contentTransition"
    ) {
        return UiModifierCategory::Screen;
    }

    if matches!(method, "visible" | "enabled" | "hoveredWhenDisabled") {
        return UiModifierCategory::State;
    }
    if matches!(
        method,
        "size"
            | "width"
            | "height"
            | "fill"
            | "fillWidth"
            | "fillHeight"
            | "fit"
            | "minSize"
            | "maxSize"
            | "aspectRatio"
            | "weight"
            | "padding"
            | "paddingXY"
            | "paddingX"
            | "paddingY"
            | "paddingTop"
            | "paddingRight"
            | "paddingBottom"
            | "paddingLeft"
            | "gap"
            | "align"
            | "justify"
            | "alignSelf"
            | "contentAlign"
            | "place"
            | "position"
            | "offset"
            | "zIndex"
            | "clip"
            | "contentFit"
            | "flipX"
            | "rotation"
            | "vertical"
            | "range"
            | "scrollSpeed"
            | "initialScroll"
            | "dragScroll"
    ) {
        return UiModifierCategory::Layout;
    }
    if matches!(
        method,
        "textShadow" | "fitText" | "reveal" | "placeholder"
    ) {
        return UiModifierCategory::Typography;
    }
    UiModifierCategory::Style
}

fn synthesize_default_modifier_syntax(
    bundle: &PluginSchemaBundle,
    inv: &InvocationSchema,
) -> String {
    let Some(ov) = inv.overloads.first() else {
        return "()".into();
    };
    if ov.params.is_empty() {
        return "()".into();
    }

    let mut paren_args: Vec<String> = Vec::new();
    let mut trailing_block: Option<String> = None;

    // Check composite color projection first so 4-channel Float01 seeds emit cleanly.
    if ov.projections.len() == 1
        && let ArgProjection::Composite { channels } = &ov.projections[0].projection
        && !ov.params.iter().any(|p| p.is_trailing_callable)
    {
        let parts: Vec<String> = channels
            .iter()
            .map(|ch| format!("{:.2}", ch.suggested_seed))
            .collect();
        return format!("({})", parts.join(", "));
    }

    for (idx, param) in ov.params.iter().enumerate() {
        if ui_param_is_callable(param) {
            let block = if inv.role == CallableRole::ContentBuilder {
                match inv.callable.public_name.as_str() {
                    "checked" => "{ image(\"ui/toggle_on\") }".to_string(),
                    "hovered" => "{ text(\"Hovered\").fontSize(32).color(1, 1, 1, 1) }".to_string(),
                    "pressed" => {
                        "{ text(\"Pressed\").fontSize(32).color(0.85, 0.9, 1, 1) }".to_string()
                    }
                    _ => "{ spacer() }".to_string(),
                }
            } else if param.type_name.contains("(Bool)") {
                "{ active: Bool -> () }".to_string()
            } else if param.type_name.contains("(Duration)") {
                "{ dt: Duration -> () }".to_string()
            } else if param.type_name.contains("(Float)") {
                "{ value: Float -> () }".to_string()
            } else {
                "{ () }".to_string()
            };
            trailing_block = Some(block);
            continue;
        }

        if param.omission.is_omittable() {
            continue;
        }

        let pid = ParamId(idx as u16);
        let seed_lit = ov
            .projections
            .iter()
            .find(|p| p.projection.covers_param(pid))
            .and_then(|p| p.property.meta.suggested_value.as_ref());

        let arg_src = if let Some(lit) = seed_lit {
            format_seed_property_literal(lit)
        } else {
            format_fallback_param_seed(bundle, inv.callable.public_name.as_str(), param)
        };
        paren_args.push(arg_src);
    }

    match (paren_args.is_empty(), trailing_block) {
        (true, Some(block)) => block,
        (false, Some(block)) => format!("({}) {block}", paren_args.join(", ")),
        (true, None) => "()".into(),
        (false, None) => format!("({})", paren_args.join(", ")),
    }
}

fn format_seed_property_literal(lit: &PropertyLiteral) -> String {
    match lit {
        PropertyLiteral::Bool(b) => b.to_string(),
        PropertyLiteral::Dimension(dim) => dim.to_hks_canonical(),
        PropertyLiteral::Number(NumericLiteral::Int(i)) => i.to_string(),
        PropertyLiteral::Number(NumericLiteral::UInt(u)) => u.to_string(),
        PropertyLiteral::Number(NumericLiteral::Float(f)) => {
            if (f - f.round()).abs() < 1e-6 {
                format!("{:.1}", f)
            } else {
                let s = format!("{f:.3}");
                s.trim_end_matches('0').trim_end_matches('.').to_string()
            }
        }
        PropertyLiteral::Number(NumericLiteral::DurationMs(ms)) => {
            format!("{}ms", ms.round() as i64)
        }
        PropertyLiteral::String(s) => encode_hks_ui_string_literal(s),
        PropertyLiteral::Enum {
            variant, payload, ..
        } => {
            let clean = variant.trim_start_matches('.');
            if payload.is_empty() {
                format!(".{clean}")
            } else {
                let args: Vec<String> = payload
                    .iter()
                    .map(|p| match p {
                        PropertyLiteral::Number(n) => {
                            let v = n.to_lossy_f64();
                            if (v - v.round()).abs() < 1e-6 {
                                format!("{}", v.round() as i64)
                            } else {
                                format!("{v}")
                            }
                        }
                        other => format_seed_property_literal(other),
                    })
                    .collect();
                format!(".{clean}({})", args.join(", "))
            }
        }
        PropertyLiteral::Null => "null".into(),
        PropertyLiteral::List(items) => {
            let inner: Vec<String> = items.iter().map(format_seed_property_literal).collect();
            format!("[{}]", inner.join(", "))
        }
        PropertyLiteral::Vector(nums) => {
            let inner: Vec<String> = nums
                .iter()
                .map(|n| format!("{}", n.to_lossy_f64()))
                .collect();
            format!("({})", inner.join(", "))
        }
        PropertyLiteral::Record(_) => ".{}".into(),
    }
}

fn format_fallback_param_seed(
    bundle: &PluginSchemaBundle,
    method: &str,
    param: &ParamDecl,
) -> String {
    if param.type_name.contains("Duration") {
        return "300ms".into();
    }
    if matches!(method, "aspectRatio" | "weight") {
        return "1.0".into();
    }
    if method == "allowOverlay" {
        return "@ui.overlay.view".into();
    }
    match &param.domain {
        ValueDomain::Bool => "true".into(),
        ValueDomain::Int => "0".into(),
        ValueDomain::Float => "0.0".into(),
        ValueDomain::Dimension => "100".into(),
        ValueDomain::String => "\"\"".into(),
        ValueDomain::List { .. } => "[]".into(),
        ValueDomain::Optional(inner) => match &inner.domain {
            ValueDomain::String => "\"ui/placeholder\"".into(),
            ValueDomain::Dimension => "100".into(),
            _ => "null".into(),
        },
        ValueDomain::Enum(eref) => {
            if let Some(es) = bundle.enum_schema(eref)
                && let Some(first) = es.variants.first()
            {
                if first.payload.is_empty() {
                    return format!(".{}", first.name);
                }
                let zeros = vec!["0"; first.payload.len()].join(", ");
                return format!(".{}({zeros})", first.name);
            }
            ".default".into()
        }
        _ => "0.0".into(),
    }
}

static UI_MODIFIER_CATALOG_CACHE: LazyLock<Vec<UiModifierSpec>> = LazyLock::new(|| {
    let bundle = ui_universal_schema_bundle();
    let mut specs = Vec::new();

    for inv in &bundle.invocations {
        if inv.callable.domain != ScriptDomain::Ui
            || inv.callable.receiver_type.as_deref() != Some("UiNode")
        {
            continue;
        }
        let method_name = inv.callable.public_name.as_str();
        let fluent = ui_fluent_modifier_schema(None, method_name);
        let label_str = fluent
            .map(|f| f.label.clone())
            .unwrap_or_else(|| inv.display_name.clone());
        let group_str = fluent
            .and_then(|f| f.group.clone())
            .or_else(|| inv.category.clone())
            .unwrap_or_else(|| "Properties".into());
        let category = classify_schema_modifier_category(bundle, inv, fluent);
        let is_block = ui_modifier_requires_trailing_block(method_name);
        let is_zero_arg = inv
            .overloads
            .first()
            .is_some_and(|ov| ov.params.is_empty());
        let pinned = fluent.is_some_and(|f| f.pinned);
        let order = fluent.map_or(500, |f| f.order);
        let color_encoding = ui_modifier_color_encoding(method_name);
        let numeric_range = ui_modifier_numeric_policy(method_name).map(|p| p.authoring);
        let default_syntax = synthesize_default_modifier_syntax(bundle, inv);
        let doc_str = fluent
            .and_then(|f| f.doc.clone())
            .or_else(|| inv.doc.clone())
            .unwrap_or_else(|| format!("{label_str} (.{method_name})"));

        specs.push(UiModifierSpec {
            method: leak_ui_catalog_str(method_name.to_owned()),
            label: leak_ui_catalog_str(label_str),
            group: leak_ui_catalog_str(group_str),
            category,
            role: inv.role,
            is_block,
            is_zero_arg,
            pinned,
            order,
            color_encoding,
            numeric_range,
            default_syntax: leak_ui_catalog_str(default_syntax),
            description: leak_ui_catalog_str(doc_str),
        });
    }

    specs.sort_by(|a, b| {
        a.category
            .sort_rank()
            .cmp(&b.category.sort_rank())
            .then_with(|| a.order.cmp(&b.order))
            .then_with(|| a.method.cmp(b.method))
    });
    specs
});

pub fn ui_modifier_catalog() -> &'static [UiModifierSpec] {
    UI_MODIFIER_CATALOG_CACHE.as_slice()
}

pub fn ui_modifier_spec(method: &str) -> Option<&'static UiModifierSpec> {
    UI_MODIFIER_CATALOG_CACHE.iter().find(|s| s.method == method)
}

pub fn ui_modifier_category(method: &str) -> UiModifierCategory {
    ui_modifier_spec(method)
        .map(|s| s.category)
        .unwrap_or(UiModifierCategory::Style)
}

#[derive(Clone, Debug)]
pub struct UiModifier {
    pub method: String,
    pub category: UiModifierCategory,
    /// Raw arguments inside `(...)`, empty if none.
    pub args_raw: String,
    /// Raw trailing block body inside `{ ... }` (trimmed, without braces), if present.
    pub block_raw: Option<String>,
    /// Full modifier source starting with `.` (e.g. `.padding(12)` or `.hovered { ... }`).
    pub full_raw: String,
    /// Byte span from `.` to end of the modifier call (including trailing block if any).
    pub call_span: Range<usize>,
    /// Targeted inner span for editing arguments or block body when unambiguous.
    pub value_span: Option<Range<usize>>,
}

impl UiModifier {
    /// Compact display/edit value representation suitable for a single inspector field.
    pub fn edit_value(&self) -> String {
        match (&self.args_raw.is_empty(), &self.block_raw) {
            (false, Some(body)) => format!("({}) {{ {} }}", self.args_raw, body),
            (true, Some(body)) => format!("{{ {body} }}"),
            (false, None) => self.args_raw.clone(),
            (true, None) => String::new(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct UiColorProp {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
    pub call_span: Range<usize>,
}

#[derive(Clone, Debug)]
pub struct UiScalarProp {
    pub value: f32,
    pub call_span: Range<usize>,
}

#[derive(Clone, Debug)]
pub struct UiExprProp {
    pub raw: String,
    pub literal: Option<String>,
    pub call_span: Range<usize>,
    pub arg_span: Range<usize>,
}

#[derive(Clone, Debug)]
pub struct UiHelperArtSpans {
    pub asset_span: Range<usize>,
    pub x_span: Range<usize>,
    pub y_span: Range<usize>,
    pub w_span: Range<usize>,
    pub h_span: Range<usize>,
}

#[derive(Clone, Debug)]
pub struct UiWidgetNode {
    pub id: usize,
    pub parent_id: Option<usize>,
    pub depth: usize,
    pub kind: UiWidgetKind,
    pub callee_name: String,
    pub label: String,
    /// Full span of this widget statement/expression in the source file.
    pub expr_span: Range<usize>,
    /// Exact byte span of the `callee(...) { ... }.modifiers(...)` invocation chain for
    /// `HksSourceBackend` (`TargetId::HksInvocation`), distinct from enclosing passthrough wrappers.
    pub invocation_span: Range<usize>,
    /// Number of parenthesized head arguments on the root constructor call (e.g. `0` for
    /// `button { ... }` vs `1` for `button(index) { ... }`).
    pub head_arg_count: usize,
    /// Number of statements inside the widget's trailing content block, if present.
    pub body_stmt_count: usize,
    /// Trailing `{ ... }` block span if this widget is a container.
    pub block_span: Option<Range<usize>>,
    /// Primary content argument (asset ID for `image`/`art`, text expression for `text`,
    /// condition expression for `if`/`while`, value expression for `slider`/`toggle`/`progress`).
    pub content_raw: Option<String>,
    pub content_literal: Option<String>,
    pub content_span: Option<Range<usize>>,
    /// Parsed 0.5.0 layout specification (last-write-wins across all sizing/spacing/alignment/position modifiers).
    pub layout: UiNodeLayoutSpec,
    /// Last-write-wins modifier ownership per axis (`width`, `height`, `position`) for `HksSourceBackend` edits.
    pub effective_owners: EffectivePropertyOwners,
    pub font_size: Option<UiScalarProp>,
    pub color: Option<UiColorProp>,
    pub overlay_color: Option<UiColorProp>,
    pub surface_color: Option<UiColorProp>,
    pub hovered_surface_color: Option<UiColorProp>,
    pub tint_color: Option<UiColorProp>,
    pub visible: Option<UiExprProp>,
    pub enabled: Option<UiExprProp>,
    pub button_image: Option<UiExprProp>,
    pub hovered_button_image: Option<UiExprProp>,
    pub hovered_image_literal: Option<String>,
    pub pressed_image_literal: Option<String>,
    pub background_image: Option<UiExprProp>,
    pub on_click_raw: Option<String>,
    pub on_click_span: Option<Range<usize>>,
    pub on_click_call_span: Option<Range<usize>>,
    pub modifiers: Vec<UiModifier>,
    pub helper_art: Option<UiHelperArtSpans>,
    /// Authoritative Bevy/Taffy logical canvas rectangle `[x, y, width, height]`.
    pub resolved_rect: [f32; 4],
    /// Authoritative Taffy border-deducted parent containing block `[x, y, width, height]`
    /// (used for absolute `.position(...)` and absolute-child `%` sizing).
    pub containing_block_rect: [f32; 4],
    /// Authoritative sizing reference rectangle `[x, y, width, height]` for `%` sizing
    /// (border+padding-deducted flow content area, resolved Grid track cell, or border-deducted
    /// containing block for positioned widgets).
    pub sizing_reference_rect: [f32; 4],
    pub children: Vec<usize>,
}

impl UiWidgetNode {
    /// Returns `true` when this node is the authored root widget of the UI entry function.
    pub fn is_root_widget(&self) -> bool {
        self.parent_id.is_none()
    }

    /// Returns `true` when this node participates in a flow container (`column`, `row`, `grid`,
    /// `scroll`, `choiceOptions`) without `.position(...)`.
    pub fn is_flow_child(&self, model: &UiDocumentModel) -> bool {
        if self.kind.is_control_flow() || self.layout.position.is_some() {
            return false;
        }
        let mut cur = self.parent_id;
        while let Some(pid) = cur {
            let Some(p) = model.nodes.get(pid) else {
                break;
            };
            if p.kind.is_control_flow() {
                cur = p.parent_id;
                continue;
            }
            return p.kind.is_flow_container();
        }
        false
    }
}

// ---------------------------------------------------------------------------
// Module Outline (Imports, State Vars, Helper Fns, Exported UI Entry Points)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct UiImportDecl {
    pub names: Vec<String>,
    pub module_raw: String,
    pub span: Range<usize>,
}

#[derive(Clone, Debug)]
pub struct UiStateVarDecl {
    pub is_global: bool,
    pub mutable: bool,
    pub name: String,
    pub ty_raw: Option<String>,
    pub value_raw: Option<String>,
    pub span: Range<usize>,
}

#[derive(Clone, Debug)]
pub struct UiParamDecl {
    pub name: String,
    pub ty_raw: Option<String>,
    pub ty_span: Option<Range<usize>>,
    pub has_default_or_attrs: bool,
    pub span: Range<usize>,
}

#[derive(Clone, Debug)]
pub struct UiRecordFieldDecl {
    pub name: String,
    pub ty_raw: String,
    pub ty_span: Range<usize>,
    pub span: Range<usize>,
}

#[derive(Clone, Debug)]
pub struct UiHelperFnDecl {
    pub exported: bool,
    pub name: String,
    pub params: Vec<UiParamDecl>,
    pub return_type_raw: Option<String>,
    /// Byte offset where `global fn` / `fn` begins (after any leading attributes).
    pub decl_start: usize,
    pub span: Range<usize>,
    pub body_span: Range<usize>,
}

#[derive(Clone, Debug)]
pub struct UiEntryPointDecl {
    pub name: String,
    pub params: Vec<UiParamDecl>,
    /// Context parameters declared via `@:context(...)` on this entry.
    pub context_params: Vec<UiParamDecl>,
    /// Name of the `Modal<P, R>` context (or legacy parameter) when this entry is a modal (e.g. `"modal"`, `"close"`).
    pub modal_param_name: Option<String>,
    /// Raw props type `P` from `Modal<P, R>` when this entry is a modal (e.g. `"Unit"`, `"String"`, `".{ page: Int }"`).
    pub modal_props_type: Option<String>,
    /// Exact AST byte span of `P` inside `Modal<P, R>` (if present).
    pub modal_props_span: Option<Range<usize>>,
    /// Parsed AST fields when `P` inside `Modal<P, R>` is a record type `.{ ... }`.
    pub modal_props_record_fields: Option<Vec<UiRecordFieldDecl>>,
    /// `None` = non-modal; `Some("Unit")` = `Modal<P, Unit>`; `Some(R)` = `Modal<P, R>`.
    pub close_return_type: Option<String>,
    /// Exact AST byte span of `R` inside `Modal<P, R>` (if present).
    pub modal_return_span: Option<Range<usize>>,
    /// Byte span of the `@:context(...)` attribute containing the modal context parameter (if present).
    pub modal_context_attr_span: Option<Range<usize>>,
    /// Byte span of the `modal: Modal<P, R>` parameter inside `@:context(...)` (if present).
    pub modal_context_param_span: Option<Range<usize>>,
    /// Number of sibling non-modal parameters inside the same `@:context(...)` attribute.
    pub modal_context_sibling_count: usize,
    /// Byte span of a legacy regular modal/close-callback parameter (identified by type, never name).
    pub legacy_modal_param_span: Option<Range<usize>>,
    /// Byte span strictly inside `(...)` of the entry regular parameter list.
    pub params_span: Range<usize>,
    /// Byte offset where `global fn` / `fn` begins (insertion anchor for `@:context(...)`).
    pub decl_start: usize,
    pub span: Range<usize>,
    pub body_span: Range<usize>,
}

impl UiEntryPointDecl {
    /// Returns the declared modal context identifier (preserving any legal name such as `"close"`
    /// or `"modal"`) when this entry uses a first-class `@:context(...: Modal<P, R>)` parameter.
    pub fn modal_context_param_name(&self) -> Option<&str> {
        self.modal_context_param_span
            .as_ref()
            .and_then(|_| self.modal_param_name.as_deref())
    }
}

#[derive(Clone, Debug, Default)]
pub struct UiModuleOutline {
    pub imports: Vec<UiImportDecl>,
    pub state_vars: Vec<UiStateVarDecl>,
    pub helpers: Vec<UiHelperFnDecl>,
    pub entries: Vec<UiEntryPointDecl>,
    pub active_entry_name: Option<String>,
}

impl UiModuleOutline {
    pub fn active_entry(&self) -> Option<&UiEntryPointDecl> {
        if let Some(name) = &self.active_entry_name
            && let Some(e) = self.entries.iter().find(|e| &e.name == name)
        {
            return Some(e);
        }
        self.entries.first()
    }
}

#[derive(Clone, Debug, Default)]
pub struct UiDocumentModel {
    pub nodes: Vec<UiWidgetNode>,
    pub root_ids: Vec<usize>,
    pub outline: UiModuleOutline,
    pub parse_error: Option<String>,
}

impl UiDocumentModel {
    pub fn node(&self, id: usize) -> Option<&UiWidgetNode> {
        self.nodes.get(id)
    }

    pub fn root_container_id(&self) -> Option<usize> {
        self.root_ids
            .iter()
            .copied()
            .find(|&id| self.nodes.get(id).is_some_and(|n| n.kind.is_container()))
            .or_else(|| self.nodes.iter().find(|n| n.kind.is_container()).map(|n| n.id))
    }

    /// Authoritative Taffy border-deducted containing block rectangle for `node_id`.
    pub fn coord_reference_rect(&self, node_id: usize, canvas_size: (u32, u32)) -> [f32; 4] {
        self.nodes
            .get(node_id)
            .map(|n| n.containing_block_rect)
            .unwrap_or([0.0, 0.0, canvas_size.0.max(1) as f32, canvas_size.1.max(1) as f32])
    }
}

/// Parse a UI `.hks` file into a visual widget hierarchy and module outline using the first
/// exported `global fn ... -> UiNode` entry point.
pub fn parse_ui_document(source: &str, canvas_size: (u32, u32)) -> UiDocumentModel {
    parse_ui_document_entry(source, canvas_size, None)
}

/// Parse a UI `.hks` file into a visual widget hierarchy and module outline, selecting a specific
/// exported `global fn <entry_name>(...) -> UiNode` when provided.
pub fn parse_ui_document_entry(
    source: &str,
    canvas_size: (u32, u32),
    entry_name: Option<&str>,
) -> UiDocumentModel {
    parse_ui_document_entry_with_env(
        source,
        &UiPreviewEnvironment::from_canvas(canvas_size),
        entry_name,
    )
}

/// Like [`parse_ui_document_entry`], using explicit preview environment inputs (design viewport,
/// safe-area insets, and optional known image dimensions).
pub fn parse_ui_document_entry_with_env(
    source: &str,
    env: &UiPreviewEnvironment,
    entry_name: Option<&str>,
) -> UiDocumentModel {
    let parsed = match hiraku_script::parse_program(source) {
        Ok(p) => p,
        Err(errs) => {
            let msg = errs
                .first()
                .map(|e| format!("{e:?}"))
                .unwrap_or_else(|| "UI parse error".to_string());
            return UiDocumentModel {
                nodes: Vec::new(),
                root_ids: Vec::new(),
                outline: UiModuleOutline::default(),
                parse_error: Some(msg),
            };
        }
    };

    let mut outline = extract_module_outline(source, &parsed.statements);

    let mut ctx = ParseCtx {
        source,
        nodes: Vec::new(),
        root_ids: Vec::new(),
    };

    // Locate the requested exported `global fn ... -> UiNode` component function, falling back to
    // the first exported UI entry function if none matches; otherwise walk top-level statements.
    let target_name = entry_name
        .filter(|want| outline.entries.iter().any(|e| e.name == *want))
        .map(str::to_string)
        .or_else(|| outline.entries.first().map(|e| e.name.clone()));
    outline.active_entry_name = target_name.clone();

    let mut found_entry = false;
    if let Some(active_name) = target_name.as_deref() {
        for stmt in &parsed.statements {
            if let Stmt::Function {
                exported: true,
                name,
                return_type: Some(ret),
                body,
                ..
            } = stmt
                && name == active_name
                && hiraku_ui::is_ui_node_type(ret)
            {
                found_entry = true;
                ctx.walk_block(body, None, 0);
                break;
            }
        }
    }
    if !found_entry {
        for stmt in &parsed.statements {
            ctx.walk_stmt(stmt, None, 0);
        }
    }

    // Solve authoritative Bevy 0.20 / Taffy 0.14 layout for the entire widget tree.
    solve_ui_preview_layout_with_env(&mut ctx.nodes, &ctx.root_ids, env);

    UiDocumentModel {
        nodes: ctx.nodes,
        root_ids: ctx.root_ids,
        outline,
        parse_error: None,
    }
}

fn slice_span(source: &str, span: Span) -> &str {
    source.get(span.range()).unwrap_or("")
}

fn find_fn_params_span(source: &str, fn_span: Span, body_span: Span) -> Range<usize> {
    let header_start = fn_span.start.min(source.len());
    let header_end = body_span.start.min(source.len());
    if header_start >= header_end {
        return header_start..header_start;
    }
    let header = &source[header_start..header_end];
    let Some(open_rel) = header.find('(') else {
        return header_start..header_start;
    };
    let mut depth = 0usize;
    for (idx, ch) in header[open_rel..].char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    let start = header_start + open_rel + 1;
                    let end = header_start + open_rel + idx;
                    return start..end;
                }
            }
            _ => {}
        }
    }
    let pos = header_start + open_rel + 1;
    pos..pos
}

fn extract_modal_props_and_return_type(source: &str, ty: &TypeExpr) -> Option<(String, String)> {
    match &ty.kind {
        TypeExprKind::Applied { name, arguments } if name == "Modal" => {
            if arguments.len() >= 2 {
                let props = slice_span(source, arguments[0].span).trim().to_string();
                let ret = slice_span(source, arguments[1].span).trim().to_string();
                Some((props, ret))
            } else {
                Some(("Unit".to_string(), "Unit".to_string()))
            }
        }
        _ => extract_close_return_type(source, ty).map(|ret| ("Unit".to_string(), ret)),
    }
}

fn extract_close_return_type(source: &str, ty: &TypeExpr) -> Option<String> {
    match &ty.kind {
        TypeExprKind::Applied { name, arguments } if name == "Modal" => {
            if arguments.len() >= 2 {
                Some(slice_span(source, arguments[1].span).trim().to_string())
            } else {
                Some("Unit".to_string())
            }
        }
        TypeExprKind::Function { parameters, .. } => {
            if parameters.is_empty() {
                Some("Unit".to_string())
            } else {
                let joined: Vec<String> = parameters
                    .iter()
                    .map(|p| slice_span(source, p.span).trim().to_string())
                    .collect();
                Some(joined.join(", "))
            }
        }
        TypeExprKind::Applied { name, arguments } if name == "Fn" => {
            if arguments.is_empty() {
                Some("Unit".to_string())
            } else {
                Some(slice_span(source, arguments[0].span).trim().to_string())
            }
        }
        _ => {
            let raw = slice_span(source, ty.span).trim();
            if let Some(after_fn) = raw.strip_prefix("Fn(")
                && let Some(close_paren) = after_fn.find(')')
            {
                let inner = after_fn[..close_paren].trim();
                return Some(if inner.is_empty() {
                    "Unit".to_string()
                } else {
                    inner.to_string()
                });
            }
            None
        }
    }
}

fn extract_module_outline(source: &str, statements: &[Stmt]) -> UiModuleOutline {
    let mut outline = UiModuleOutline::default();

    for stmt in statements {
        match stmt {
            Stmt::LetDestructure { names, value, span } => {
                outline.imports.push(UiImportDecl {
                    names: names.iter().map(|(n, _)| n.clone()).collect(),
                    module_raw: slice_span(source, value.span).trim().to_string(),
                    span: span.range(),
                });
            }
            Stmt::Let {
                mutable,
                name,
                type_annotation,
                value,
                span,
            } => {
                if matches!(
                    &value.kind,
                    ExprKind::ModuleRef { .. } | ExprKind::ModuleValue(_)
                ) {
                    outline.imports.push(UiImportDecl {
                        names: vec![name.clone()],
                        module_raw: slice_span(source, value.span).trim().to_string(),
                        span: span.range(),
                    });
                } else {
                    outline.state_vars.push(UiStateVarDecl {
                        is_global: false,
                        mutable: *mutable,
                        name: name.clone(),
                        ty_raw: type_annotation
                            .as_ref()
                            .map(|t| slice_span(source, t.span).trim().to_string()),
                        value_raw: Some(slice_span(source, value.span).trim().to_string()),
                        span: span.range(),
                    });
                }
            }
            Stmt::Global {
                mutable,
                name,
                type_annotation,
                value,
                span,
            } => {
                outline.state_vars.push(UiStateVarDecl {
                    is_global: true,
                    mutable: *mutable,
                    name: name.clone(),
                    ty_raw: type_annotation
                        .as_ref()
                        .map(|t| slice_span(source, t.span).trim().to_string()),
                    value_raw: value
                        .as_ref()
                        .map(|v| slice_span(source, v.span).trim().to_string()),
                    span: span.range(),
                });
            }
            Stmt::Function {
                attributes,
                exported,
                name,
                context_parameters,
                parameters,
                return_type,
                body,
                span,
                ..
            } => {
                let params: Vec<UiParamDecl> = parameters
                    .iter()
                    .map(|p| UiParamDecl {
                        name: p.name.clone(),
                        ty_raw: p
                            .ty
                            .as_ref()
                            .map(|t| slice_span(source, t.span).trim().to_string()),
                        ty_span: p.ty.as_ref().map(|t| t.span.range()),
                        has_default_or_attrs: p.default.is_some() || !p.attributes.is_empty(),
                        span: p.span.range(),
                    })
                    .collect();
                let context_params: Vec<UiParamDecl> = context_parameters
                    .iter()
                    .map(|p| UiParamDecl {
                        name: p.name.clone(),
                        ty_raw: p
                            .ty
                            .as_ref()
                            .map(|t| slice_span(source, t.span).trim().to_string()),
                        ty_span: p.ty.as_ref().map(|t| t.span.range()),
                        has_default_or_attrs: p.default.is_some() || !p.attributes.is_empty(),
                        span: p.span.range(),
                    })
                    .collect();

                if *exported && return_type.as_ref().is_some_and(hiraku_ui::is_ui_node_type) {
                    let is_modal_ty = |p: &hiraku_script::FunctionParameter| {
                        p.ty.as_ref().is_some_and(|t| {
                            matches!(&t.kind, TypeExprKind::Applied { name, .. } if name == "Modal")
                        })
                    };
                    let ctx_modal_param = context_parameters.iter().find(|p| is_modal_ty(p));
                    // Identify legacy regular modal/close-callback parameters strictly by their
                    // modal/callable type — NEVER by parameter name (`close` / `modal`).
                    let legacy_modal_param = if ctx_modal_param.is_none() {
                        parameters.iter().find(|p| {
                            p.ty.as_ref().is_some_and(|t| {
                                extract_modal_props_and_return_type(source, t).is_some()
                            })
                        })
                    } else {
                        None
                    };
                    let modal_param = ctx_modal_param.or(legacy_modal_param);
                    let modal_parts = modal_param
                        .and_then(|p| p.ty.as_ref())
                        .and_then(|t| extract_modal_props_and_return_type(source, t));
                    let modal_param_name = modal_parts
                        .as_ref()
                        .and_then(|_| modal_param.map(|p| p.name.clone()));
                    let modal_props_type = modal_parts.as_ref().map(|(p, _)| p.clone());
                    let close_return_type = modal_parts.map(|(_, r)| r);
                    let (modal_props_span, modal_return_span, modal_props_record_fields) =
                        if let Some(TypeExpr {
                            kind: TypeExprKind::Applied { name, arguments },
                            ..
                        }) = modal_param.and_then(|p| p.ty.as_ref())
                            && name == "Modal"
                            && arguments.len() >= 2
                        {
                            let rec_fields = match &arguments[0].kind {
                                TypeExprKind::Record(fields) => Some(
                                    fields
                                        .iter()
                                        .map(|f| UiRecordFieldDecl {
                                            name: f.name.clone(),
                                            ty_raw: slice_span(source, f.ty.span)
                                                .trim()
                                                .to_string(),
                                            ty_span: f.ty.span.range(),
                                            span: f.span.range(),
                                        })
                                        .collect(),
                                ),
                                _ => None,
                            };
                            (
                                Some(arguments[0].span.range()),
                                Some(arguments[1].span.range()),
                                rec_fields,
                            )
                        } else {
                            (None, None, None)
                        };
                    let (
                        modal_context_attr_span,
                        modal_context_param_span,
                        modal_context_sibling_count,
                    ) = if let Some(cp) = ctx_modal_param.filter(|_| close_return_type.is_some()) {
                        let owning_attr = attributes.iter().find(|attr| {
                            attr.name == "context"
                                && attr.parameters.iter().any(|ap| ap.span == cp.span)
                        });
                        (
                            owning_attr.map(|a| a.span.range()),
                            Some(cp.span.range()),
                            owning_attr.map_or(0, |a| a.parameters.len().saturating_sub(1)),
                        )
                    } else {
                        (None, None, 0)
                    };
                    let legacy_modal_param_span =
                        legacy_modal_param.map(|p| p.span.range());
                    let params_span = find_fn_params_span(source, *span, body.span);
                    let decl_start = expand_decl_span_start(source, span.range()).start;
                    let full_start = attributes
                        .first()
                        .map_or(decl_start, |a| a.span.start.min(decl_start));
                    outline.entries.push(UiEntryPointDecl {
                        name: name.clone(),
                        params,
                        context_params,
                        modal_param_name,
                        modal_props_type,
                        modal_props_span,
                        modal_props_record_fields,
                        close_return_type,
                        modal_return_span,
                        modal_context_attr_span,
                        modal_context_param_span,
                        modal_context_sibling_count,
                        legacy_modal_param_span,
                        params_span,
                        decl_start,
                        span: full_start..span.end,
                        body_span: body.span.range(),
                    });
                } else {
                    let decl_start = expand_decl_span_start(source, span.range()).start;
                    let full_start = attributes
                        .first()
                        .map_or(decl_start, |a| a.span.start.min(decl_start));
                    outline.helpers.push(UiHelperFnDecl {
                        exported: *exported,
                        name: name.clone(),
                        params,
                        return_type_raw: return_type
                            .as_ref()
                            .map(|t| slice_span(source, t.span).trim().to_string()),
                        decl_start,
                        span: full_start..span.end,
                        body_span: body.span.range(),
                    });
                }
            }
            _ => {}
        }
    }

    outline
}

struct ParseCtx<'a> {
    source: &'a str,
    nodes: Vec<UiWidgetNode>,
    root_ids: Vec<usize>,
}

impl<'a> ParseCtx<'a> {
    fn slice(&self, span: Span) -> &'a str {
        self.source.get(span.range()).unwrap_or("")
    }

    fn walk_block(&mut self, block: &'a Block, parent: Option<usize>, depth: usize) {
        for stmt in &block.statements {
            self.walk_stmt(stmt, parent, depth);
        }
    }

    fn walk_stmt(&mut self, stmt: &'a Stmt, parent: Option<usize>, depth: usize) {
        match stmt {
            Stmt::Expr(expr) => {
                self.walk_expr(expr, parent, depth);
            }
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::Global { value: Some(value), .. }
            | Stmt::Return { value: Some(value), .. } => {
                // A conditional computing a label is part of the value editor.
                // Only surface a branch here when it builds actual widgets.
                if !matches!(value.kind, ExprKind::If { .. } | ExprKind::IfLet { .. })
                    || expr_contains_widget(value)
                {
                    self.walk_expr(value, parent, depth);
                }
            }
            Stmt::While {
                condition,
                body,
                span,
            } => {
                if parent.is_none() && !block_contains_widgets(body) {
                    return;
                }
                let cond_raw = self.slice(condition.span).trim().to_string();
                let loop_id = self.push_control_node(
                    UiWidgetKind::LoopBlock,
                    "while",
                    Some(cond_raw),
                    Some(condition.span.range()),
                    span.range(),
                    Some(body.span.range()),
                    parent,
                    depth,
                );
                // Show a 1-iteration preview of loop body children on the visual canvas.
                self.walk_block(body, Some(loop_id), depth + 1);
            }
            Stmt::WhileLet {
                clauses,
                body,
                span,
            } => {
                if parent.is_none() && !block_contains_widgets(body) {
                    return;
                }
                let clauses_span = clauses
                    .first()
                    .zip(clauses.last())
                    .map(|(first, last)| first.span().start..last.span().end);
                let clauses_raw = clauses_span
                    .as_ref()
                    .and_then(|r| self.source.get(r.clone()))
                    .map(|s| s.trim().to_string());
                let loop_id = self.push_control_node(
                    UiWidgetKind::LoopBlock,
                    "while",
                    clauses_raw,
                    clauses_span,
                    span.range(),
                    Some(body.span.range()),
                    parent,
                    depth,
                );
                self.walk_block(body, Some(loop_id), depth + 1);
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn push_control_node(
        &mut self,
        kind: UiWidgetKind,
        callee_name: &str,
        content_raw: Option<String>,
        content_span: Option<Range<usize>>,
        expr_span: Range<usize>,
        block_span: Option<Range<usize>>,
        parent: Option<usize>,
        depth: usize,
    ) -> usize {
        let label = build_widget_label(kind, None, content_raw.as_deref());
        let id = self.nodes.len();
        self.nodes.push(UiWidgetNode {
            id,
            parent_id: parent,
            depth,
            kind,
            callee_name: callee_name.to_string(),
            label,
            expr_span: expr_span.clone(),
            invocation_span: expr_span,
            head_arg_count: usize::from(content_raw.is_some()),
            body_stmt_count: 0,
            block_span,
            content_raw,
            content_literal: None,
            content_span,
            layout: UiNodeLayoutSpec::default(),
            effective_owners: EffectivePropertyOwners::default(),
            font_size: None,
            color: None,
            overlay_color: None,
            surface_color: None,
            hovered_surface_color: None,
            tint_color: None,
            visible: None,
            enabled: None,
            button_image: None,
            hovered_button_image: None,
            hovered_image_literal: None,
            pressed_image_literal: None,
            background_image: None,
            on_click_raw: None,
            on_click_span: None,
            on_click_call_span: None,
            modifiers: Vec::new(),
            helper_art: None,
            resolved_rect: [0.0; 4],
            containing_block_rect: [0.0; 4],
            sizing_reference_rect: [0.0; 4],
            children: Vec::new(),
        });
        if let Some(pid) = parent {
            self.nodes[pid].children.push(id);
        } else {
            self.root_ids.push(id);
        }
        id
    }

    fn walk_expr(&mut self, expr: &'a Expr, parent: Option<usize>, depth: usize) {
        if let Some(chain) = unwrap_widget_chain(expr) {
            // Special wrapper calls like `advController(box { ... })` or `languageFont(text(...))`
            if is_passthrough_wrapper(&chain.callee_name) && chain.root_args.len() == 1 {
                let inner_expr = &chain.root_args[0].value;
                if let Some(mut inner_chain) = unwrap_widget_chain(inner_expr) {
                    inner_chain.outer_span = expr.span;
                    inner_chain.modifiers.extend(chain.modifiers);
                    self.emit_widget_chain(inner_chain, parent, depth);
                    return;
                }
                self.walk_expr(inner_expr, parent, depth);
                return;
            }

            if is_recognized_widget(&chain.callee_name) {
                self.emit_widget_chain(chain, parent, depth);
                return;
            }

            // Recurse into trailing block / arguments of unknown wrapper calls (e.g. custom helpers)
            if let Some(tb) = chain.trailing_block {
                self.walk_block(tb, parent, depth);
            }
            for arg in chain.root_args {
                self.walk_expr(&arg.value, parent, depth);
            }
            return;
        }

        match &expr.kind {
            ExprKind::If {
                condition,
                then_block,
                else_block,
            } => {
                if parent.is_none()
                    && !block_contains_widgets(then_block)
                    && !else_block.as_ref().is_some_and(block_contains_widgets)
                {
                    return;
                }
                let cond_raw = self.slice(condition.span).trim().to_string();
                let if_id = self.push_control_node(
                    UiWidgetKind::IfBranch,
                    "if",
                    Some(cond_raw),
                    Some(condition.span.range()),
                    expr.span.range(),
                    Some(then_block.span.range()),
                    parent,
                    depth,
                );
                self.walk_block(then_block, Some(if_id), depth + 1);

                if let Some(eb) = else_block {
                    let else_start =
                        find_else_keyword_start(self.source, then_block.span.end, eb.span.start);
                    let else_id = self.push_control_node(
                        UiWidgetKind::ElseBranch,
                        "else",
                        None,
                        None,
                        else_start..eb.span.end,
                        Some(eb.span.range()),
                        parent,
                        depth,
                    );
                    self.walk_block(eb, Some(else_id), depth + 1);
                }
            }
            ExprKind::IfLet {
                clauses,
                then_block,
                else_block,
            } => {
                if parent.is_none()
                    && !block_contains_widgets(then_block)
                    && !else_block.as_ref().is_some_and(block_contains_widgets)
                {
                    return;
                }
                let clauses_span = clauses
                    .first()
                    .zip(clauses.last())
                    .map(|(first, last)| first.span().start..last.span().end);
                let clauses_raw = clauses_span
                    .as_ref()
                    .and_then(|r| self.source.get(r.clone()))
                    .map(|s| s.trim().to_string());
                let if_id = self.push_control_node(
                    UiWidgetKind::IfBranch,
                    "if",
                    clauses_raw,
                    clauses_span,
                    expr.span.range(),
                    Some(then_block.span.range()),
                    parent,
                    depth,
                );
                self.walk_block(then_block, Some(if_id), depth + 1);

                if let Some(eb) = else_block {
                    let else_start =
                        find_else_keyword_start(self.source, then_block.span.end, eb.span.start);
                    let else_id = self.push_control_node(
                        UiWidgetKind::ElseBranch,
                        "else",
                        None,
                        None,
                        else_start..eb.span.end,
                        Some(eb.span.range()),
                        parent,
                        depth,
                    );
                    self.walk_block(eb, Some(else_id), depth + 1);
                }
            }
            ExprKind::Block(b) => self.walk_block(b, parent, depth),
            ExprKind::Lambda { body, .. } => self.walk_block(body, parent, depth),
            _ => {}
        }
    }

    fn parse_dim_expr(&self, expr: &Expr) -> Option<DimensionValue> {
        let raw = self.slice(expr.span).trim();
        if let Some(dim) = DimensionValue::parse_hks(raw) {
            return Some(dim);
        }
        eval_f32(expr).map(|v| DimensionValue::Px(f64::from(v)))
    }

    fn emit_widget_chain(&mut self, chain: WidgetChain<'a>, parent: Option<usize>, depth: usize) {
        let kind = match chain.callee_name.as_str() {
            "box" => UiWidgetKind::Box,
            "column" => UiWidgetKind::Column,
            "row" => UiWidgetKind::Row,
            "grid" => UiWidgetKind::Grid,
            "image" | "art" => UiWidgetKind::Image,
            "text" => UiWidgetKind::Text,
            "button" => UiWidgetKind::Button,
            "choiceOptions" => UiWidgetKind::ChoiceOptions,
            "slider" => UiWidgetKind::Slider,
            "toggle" => UiWidgetKind::Toggle,
            "checkbox" => UiWidgetKind::Checkbox,
            "textInput" => UiWidgetKind::TextInput,
            "scroll" => UiWidgetKind::Scroll,
            "progress" => UiWidgetKind::Progress,
            "spacer" => UiWidgetKind::Spacer,
            _ => UiWidgetKind::Custom,
        };

        let mut layout = UiNodeLayoutSpec::default();
        let mut effective_owners = EffectivePropertyOwners::default();
        let mut font_size: Option<UiScalarProp> = None;
        let mut color: Option<UiColorProp> = None;
        let mut overlay_color: Option<UiColorProp> = None;
        let mut surface_color: Option<UiColorProp> = None;
        let mut hovered_surface_color: Option<UiColorProp> = None;
        let mut tint_color: Option<UiColorProp> = None;
        let mut visible: Option<UiExprProp> = None;
        let mut enabled: Option<UiExprProp> = None;
        let mut button_image: Option<UiExprProp> = None;
        let mut hovered_button_image: Option<UiExprProp> = None;
        let mut hovered_image_literal: Option<String> = None;
        let mut pressed_image_literal: Option<String> = None;
        let mut background_image: Option<UiExprProp> = None;
        let mut on_click_raw: Option<String> = None;
        let mut on_click_span: Option<Range<usize>> = None;
        let mut on_click_call_span: Option<Range<usize>> = None;
        let mut modifiers: Vec<UiModifier> = Vec::with_capacity(chain.modifiers.len());
        let mut helper_art: Option<UiHelperArtSpans> = None;

        let mut content_raw: Option<String> = None;
        let mut content_literal: Option<String> = None;
        let mut content_span: Option<Range<usize>> = None;

        // Parse 0.5.0 structural constructor arguments (`grid(columns:)`, `scroll(axis:)`, `spacer(size?)`).
        match kind {
            UiWidgetKind::Grid => {
                layout.grid_columns = chain
                    .root_args
                    .first()
                    .and_then(|a| eval_f32(&a.value))
                    .map(|v| (v.round() as i32).max(1) as u16)
                    .unwrap_or(2);
            }
            UiWidgetKind::Scroll => {
                if let Some(arg0) = chain.root_args.first()
                    && let Some(axis) = UiScrollAxis::from_variant_name(self.slice(arg0.value.span))
                {
                    layout.scroll_axis = axis;
                }
            }
            UiWidgetKind::Spacer => {
                if let Some(arg0) = chain.root_args.first()
                    && !matches!(arg0.value.kind, ExprKind::Null)
                {
                    layout.spacer_fixed_size = eval_f32(&arg0.value).map(|v| v.max(0.0));
                }
            }
            _ => {}
        }

        // Helper pattern: `art("asset/id", x, y, w, h)`
        if chain.callee_name == "art" && chain.root_args.len() >= 5 {
            let a0 = &chain.root_args[0].value;
            content_raw = Some(self.slice(a0.span).trim().to_string());
            content_literal = extract_string_literal(a0);
            content_span = Some(a0.span.range());
            let x = eval_f32(&chain.root_args[1].value).unwrap_or(0.0);
            let y = eval_f32(&chain.root_args[2].value).unwrap_or(0.0);
            let w = eval_f32(&chain.root_args[3].value).unwrap_or(200.0);
            let h = eval_f32(&chain.root_args[4].value).unwrap_or(100.0);
            layout.position = Some(UiAbsolutePositionSpec {
                x: DimensionValue::Px(f64::from(x)),
                y: DimensionValue::Px(f64::from(y)),
                anchor: UiAnchor::TopLeft,
            });
            layout.width = Some(DimensionValue::Px(f64::from(w)));
            layout.height = Some(DimensionValue::Px(f64::from(h)));
            helper_art = Some(UiHelperArtSpans {
                asset_span: a0.span.range(),
                x_span: chain.root_args[1].span.range(),
                y_span: chain.root_args[2].span.range(),
                w_span: chain.root_args[3].span.range(),
                h_span: chain.root_args[4].span.range(),
            });
        } else if let Some(first_arg) = chain.root_args.first() {
            content_raw = Some(self.slice(first_arg.value.span).trim().to_string());
            content_literal = extract_string_literal(&first_arg.value);
            content_span = Some(first_arg.value.span.range());
        }

        let mut method_counts: std::collections::HashMap<&str, usize> =
            std::collections::HashMap::new();
        for m in &chain.modifiers {
            let occurrence = {
                let entry = method_counts.entry(m.name.as_str()).or_insert(0);
                let cur = *entry;
                *entry += 1;
                cur
            };
            let call_span = m.dot_span.start..m.call_span.end;
            let args_raw = if !m.args.is_empty() {
                let s = m.args.first().unwrap().span.start;
                let e = m.args.last().unwrap().span.end;
                self.source.get(s..e).unwrap_or("").trim().to_string()
            } else {
                String::new()
            };
            let block_raw = m.trailing_block.map(|tb| {
                let raw_block = self.slice(tb.span).trim();
                raw_block
                    .strip_prefix('{')
                    .and_then(|s| s.strip_suffix('}'))
                    .unwrap_or(raw_block)
                    .trim()
                    .to_string()
            });
            let value_span = match (m.args.is_empty(), m.trailing_block) {
                (true, Some(tb)) => Some(tb.span.range()),
                (false, None) => {
                    let s = m.args.first().unwrap().span.start;
                    let e = m.args.last().unwrap().span.end;
                    Some(s..e)
                }
                _ => None,
            };
            let full_raw = self
                .source
                .get(call_span.clone())
                .unwrap_or("")
                .trim()
                .to_string();

            modifiers.push(UiModifier {
                method: m.name.clone(),
                category: ui_modifier_category(&m.name),
                args_raw,
                block_raw: block_raw.clone(),
                full_raw,
                call_span: call_span.clone(),
                value_span,
            });

            match m.name.as_str() {
                // --- Sizing & Flex (0.5.0 last-write-wins + EffectivePropertyOwners) ---
                "size" => {
                    let (w_arg, h_arg) = bind_two_named_or_pos_args(m.args, "width", "height");
                    if let Some(arg) = w_arg
                        && !matches!(arg.value.kind, ExprKind::Null)
                        && let Some(dim) = self.parse_dim_expr(&arg.value)
                    {
                        layout.width = Some(dim);
                        effective_owners.width = Some(AxisPropertyOwner {
                            kind: SizeAxisOwnerKind::SizeModifierParam,
                            method: "size".into(),
                            occurrence,
                            call_span: call_span.clone(),
                            unit: dim.unit(),
                            raw_spelling: Some(self.slice(arg.value.span).trim().to_owned()),
                        });
                    }
                    if let Some(arg) = h_arg
                        && !matches!(arg.value.kind, ExprKind::Null)
                        && let Some(dim) = self.parse_dim_expr(&arg.value)
                    {
                        layout.height = Some(dim);
                        effective_owners.height = Some(AxisPropertyOwner {
                            kind: SizeAxisOwnerKind::SizeModifierParam,
                            method: "size".into(),
                            occurrence,
                            call_span: call_span.clone(),
                            unit: dim.unit(),
                            raw_spelling: Some(self.slice(arg.value.span).trim().to_owned()),
                        });
                    }
                }
                "width" if !m.args.is_empty() => {
                    if let Some(dim) = self.parse_dim_expr(&m.args[0].value) {
                        layout.width = Some(dim);
                        effective_owners.width = Some(AxisPropertyOwner {
                            kind: SizeAxisOwnerKind::SingleModifier,
                            method: "width".into(),
                            occurrence,
                            call_span: call_span.clone(),
                            unit: dim.unit(),
                            raw_spelling: Some(self.slice(m.args[0].value.span).trim().to_owned()),
                        });
                    }
                }
                "height" if !m.args.is_empty() => {
                    if let Some(dim) = self.parse_dim_expr(&m.args[0].value) {
                        layout.height = Some(dim);
                        effective_owners.height = Some(AxisPropertyOwner {
                            kind: SizeAxisOwnerKind::SingleModifier,
                            method: "height".into(),
                            occurrence,
                            call_span: call_span.clone(),
                            unit: dim.unit(),
                            raw_spelling: Some(self.slice(m.args[0].value.span).trim().to_owned()),
                        });
                    }
                }
                "fill" => {
                    layout.width = Some(DimensionValue::Fill);
                    layout.height = Some(DimensionValue::Fill);
                    effective_owners.width = Some(AxisPropertyOwner {
                        kind: SizeAxisOwnerKind::ShorthandModifier("fill"),
                        method: "fill".into(),
                        occurrence,
                        call_span: call_span.clone(),
                        unit: DimensionUnit::Fill,
                        raw_spelling: None,
                    });
                    effective_owners.height = Some(AxisPropertyOwner {
                        kind: SizeAxisOwnerKind::ShorthandModifier("fill"),
                        method: "fill".into(),
                        occurrence,
                        call_span: call_span.clone(),
                        unit: DimensionUnit::Fill,
                        raw_spelling: None,
                    });
                }
                "fillWidth" => {
                    layout.width = Some(DimensionValue::Fill);
                    effective_owners.width = Some(AxisPropertyOwner {
                        kind: SizeAxisOwnerKind::ShorthandModifier("fillWidth"),
                        method: "fillWidth".into(),
                        occurrence,
                        call_span: call_span.clone(),
                        unit: DimensionUnit::Fill,
                        raw_spelling: None,
                    });
                }
                "fillHeight" => {
                    layout.height = Some(DimensionValue::Fill);
                    effective_owners.height = Some(AxisPropertyOwner {
                        kind: SizeAxisOwnerKind::ShorthandModifier("fillHeight"),
                        method: "fillHeight".into(),
                        occurrence,
                        call_span: call_span.clone(),
                        unit: DimensionUnit::Fill,
                        raw_spelling: None,
                    });
                }
                "fit" => {
                    layout.width = Some(DimensionValue::Fit);
                    layout.height = Some(DimensionValue::Fit);
                    effective_owners.width = Some(AxisPropertyOwner {
                        kind: SizeAxisOwnerKind::ShorthandModifier("fit"),
                        method: "fit".into(),
                        occurrence,
                        call_span: call_span.clone(),
                        unit: DimensionUnit::Fit,
                        raw_spelling: None,
                    });
                    effective_owners.height = Some(AxisPropertyOwner {
                        kind: SizeAxisOwnerKind::ShorthandModifier("fit"),
                        method: "fit".into(),
                        occurrence,
                        call_span: call_span.clone(),
                        unit: DimensionUnit::Fit,
                        raw_spelling: None,
                    });
                }
                "minSize" => {
                    let (w_arg, h_arg) = bind_two_named_or_pos_args(m.args, "width", "height");
                    if let Some(arg) = w_arg
                        && !matches!(arg.value.kind, ExprKind::Null)
                        && let Some(dim) = self.parse_dim_expr(&arg.value)
                    {
                        layout.min_width = Some(dim);
                    }
                    if let Some(arg) = h_arg
                        && !matches!(arg.value.kind, ExprKind::Null)
                        && let Some(dim) = self.parse_dim_expr(&arg.value)
                    {
                        layout.min_height = Some(dim);
                    }
                }
                "maxSize" => {
                    let (w_arg, h_arg) = bind_two_named_or_pos_args(m.args, "width", "height");
                    if let Some(arg) = w_arg
                        && !matches!(arg.value.kind, ExprKind::Null)
                        && let Some(dim) = self.parse_dim_expr(&arg.value)
                    {
                        layout.max_width = Some(dim);
                    }
                    if let Some(arg) = h_arg
                        && !matches!(arg.value.kind, ExprKind::Null)
                        && let Some(dim) = self.parse_dim_expr(&arg.value)
                    {
                        layout.max_height = Some(dim);
                    }
                }
                "aspectRatio" if !m.args.is_empty() => {
                    if let Some(r) = eval_f32(&m.args[0].value)
                        && r > 0.0
                    {
                        layout.aspect_ratio = Some(r);
                    }
                }
                "weight" if !m.args.is_empty() => {
                    layout.has_weight_modifier = true;
                    if let Some(w) = eval_f32(&m.args[0].value)
                        && w > 0.0
                    {
                        layout.weight = Some(w);
                    }
                }

                // --- Spacing ---
                "padding" if !m.args.is_empty() => {
                    if let Some(p) = eval_f32(&m.args[0].value) {
                        let p = p.max(0.0);
                        layout.padding = UiPaddingSpec {
                            top: p,
                            right: p,
                            bottom: p,
                            left: p,
                        };
                    }
                }
                "paddingXY" if m.args.len() >= 2 => {
                    if let Some(x) = eval_f32(&m.args[0].value) {
                        let x = x.max(0.0);
                        layout.padding.left = x;
                        layout.padding.right = x;
                    }
                    if let Some(y) = eval_f32(&m.args[1].value) {
                        let y = y.max(0.0);
                        layout.padding.top = y;
                        layout.padding.bottom = y;
                    }
                }
                "paddingX" if !m.args.is_empty() => {
                    if let Some(v) = eval_f32(&m.args[0].value) {
                        let v = v.max(0.0);
                        layout.padding.left = v;
                        layout.padding.right = v;
                    }
                }
                "paddingY" if !m.args.is_empty() => {
                    if let Some(v) = eval_f32(&m.args[0].value) {
                        let v = v.max(0.0);
                        layout.padding.top = v;
                        layout.padding.bottom = v;
                    }
                }
                "paddingTop" if !m.args.is_empty() => {
                    if let Some(v) = eval_f32(&m.args[0].value) {
                        layout.padding.top = v.max(0.0);
                    }
                }
                "paddingRight" if !m.args.is_empty() => {
                    if let Some(v) = eval_f32(&m.args[0].value) {
                        layout.padding.right = v.max(0.0);
                    }
                }
                "paddingBottom" if !m.args.is_empty() => {
                    if let Some(v) = eval_f32(&m.args[0].value) {
                        layout.padding.bottom = v.max(0.0);
                    }
                }
                "paddingLeft" if !m.args.is_empty() => {
                    if let Some(v) = eval_f32(&m.args[0].value) {
                        layout.padding.left = v.max(0.0);
                    }
                }
                "gap" if !m.args.is_empty() => {
                    if let Some(g) = eval_f32(&m.args[0].value) {
                        layout.gap = g.max(0.0);
                    }
                }

                // --- Alignment, Placement, Position, Offset, Layering ---
                "align" if !m.args.is_empty() => {
                    if let Some(a) = UiAlign::from_variant_name(self.slice(m.args[0].value.span)) {
                        layout.align = Some(a);
                    }
                }
                "justify" if !m.args.is_empty() => {
                    if let Some(j) = UiJustify::from_variant_name(self.slice(m.args[0].value.span))
                    {
                        layout.justify = Some(j);
                    }
                }
                "alignSelf" if !m.args.is_empty() => {
                    if let Some(a) = UiAlign::from_variant_name(self.slice(m.args[0].value.span)) {
                        layout.align_self = Some(a);
                    }
                }
                "contentAlign" if !m.args.is_empty() => {
                    if let Some(a) = UiAnchor::from_variant_name(self.slice(m.args[0].value.span)) {
                        layout.content_align = Some(a);
                    }
                }
                "place" if !m.args.is_empty() => {
                    if let Some(a) = UiAnchor::from_variant_name(self.slice(m.args[0].value.span)) {
                        layout.place = Some(a);
                    }
                }
                "position" => {
                    let (x_arg, y_arg, anchor_arg) =
                        bind_three_named_or_pos_args(m.args, "x", "y", "anchor");
                    let prev = layout.position;
                    let prev_owner = effective_owners.position.clone();
                    let x_supplied = x_arg
                        .filter(|a| !matches!(a.value.kind, ExprKind::Null))
                        .and_then(|a| self.parse_dim_expr(&a.value));
                    let y_supplied = y_arg
                        .filter(|a| !matches!(a.value.kind, ExprKind::Null))
                        .and_then(|a| self.parse_dim_expr(&a.value));
                    let anchor_supplied = anchor_arg
                        .filter(|a| !matches!(a.value.kind, ExprKind::Null))
                        .and_then(|a| UiAnchor::from_variant_name(self.slice(a.value.span)));

                    // Match runtime `ui_position` semantics: omitted axes/anchor preserve prior
                    // `.position(...)` values instead of resetting to 0 / `.topLeft`.
                    let x_dim = x_supplied
                        .or_else(|| prev.map(|p| p.x))
                        .unwrap_or(DimensionValue::Px(0.0));
                    let y_dim = y_supplied
                        .or_else(|| prev.map(|p| p.y))
                        .unwrap_or(DimensionValue::Px(0.0));
                    let anchor = anchor_supplied
                        .or_else(|| prev.map(|p| p.anchor))
                        .unwrap_or(UiAnchor::TopLeft);

                    layout.position = Some(UiAbsolutePositionSpec {
                        x: x_dim,
                        y: y_dim,
                        anchor,
                    });
                    effective_owners.position = Some(PositionPropertyOwner {
                        call_span: call_span.clone(),
                        last_occurrence: occurrence,
                        x_occurrence: if x_supplied.is_some() {
                            Some(occurrence)
                        } else {
                            prev_owner.as_ref().and_then(|p| p.x_occurrence)
                        },
                        y_occurrence: if y_supplied.is_some() {
                            Some(occurrence)
                        } else {
                            prev_owner.as_ref().and_then(|p| p.y_occurrence)
                        },
                        x_call_span: if x_supplied.is_some() {
                            Some(call_span.clone())
                        } else {
                            prev_owner.as_ref().and_then(|p| p.x_call_span.clone())
                        },
                        y_call_span: if y_supplied.is_some() {
                            Some(call_span.clone())
                        } else {
                            prev_owner.as_ref().and_then(|p| p.y_call_span.clone())
                        },
                        x_unit: x_dim.unit(),
                        y_unit: y_dim.unit(),
                        x_raw: if x_supplied.is_some() {
                            x_arg.map(|a| self.slice(a.value.span).trim().to_owned())
                        } else {
                            prev_owner.as_ref().and_then(|p| p.x_raw.clone())
                        },
                        y_raw: if y_supplied.is_some() {
                            y_arg.map(|a| self.slice(a.value.span).trim().to_owned())
                        } else {
                            prev_owner.as_ref().and_then(|p| p.y_raw.clone())
                        },
                        anchor,
                    });
                }
                "viewport" if !m.args.is_empty() => {
                    let raw = self.slice(m.args[0].value.span).trim();
                    let variant = raw
                        .strip_prefix("Viewport.")
                        .or_else(|| raw.strip_prefix('.'))
                        .unwrap_or(raw);
                    match variant {
                        "design" => layout.viewport_design = true,
                        "full" => layout.viewport_design = false,
                        _ => {}
                    }
                }
                "safeArea" => {
                    layout.safe_area = true;
                }
                "vertical" => {
                    layout.slider_vertical = true;
                }
                "offset" => {
                    let (x_arg, y_arg) = bind_two_named_or_pos_args(m.args, "x", "y");
                    if let Some(x) = x_arg.and_then(|a| eval_f32(&a.value)) {
                        layout.offset[0] = x;
                    }
                    if let Some(y) = y_arg.and_then(|a| eval_f32(&a.value)) {
                        layout.offset[1] = y;
                    }
                }
                "zIndex" if !m.args.is_empty() => {
                    if let Some(z) = eval_f32(&m.args[0].value) {
                        layout.z_index = z.round() as i32;
                    }
                }
                "clip" => {
                    layout.clip = true;
                }
                "border" if !m.args.is_empty() => {
                    if let Some(bw) = eval_f32(&m.args[0].value) {
                        layout.border_width = bw.max(0.0);
                    }
                }

                // --- Typography, Paint & Interaction ---
                "fontSize" if !m.args.is_empty() => {
                    if let Some(v) = eval_f32(&m.args[0].value) {
                        font_size = Some(UiScalarProp {
                            value: v,
                            call_span,
                        });
                    }
                }
                "color" if m.args.len() >= 3 => {
                    let r = eval_f32(&m.args[0].value).unwrap_or(1.0);
                    let g = eval_f32(&m.args[1].value).unwrap_or(1.0);
                    let b = eval_f32(&m.args[2].value).unwrap_or(1.0);
                    let a = m.args.get(3).and_then(|x| eval_f32(&x.value)).unwrap_or(1.0);
                    color = Some(UiColorProp { r, g, b, a, call_span });
                }
                "overlay" if m.args.len() >= 3 => {
                    let r = eval_f32(&m.args[0].value).unwrap_or(0.0);
                    let g = eval_f32(&m.args[1].value).unwrap_or(0.0);
                    let b = eval_f32(&m.args[2].value).unwrap_or(0.0);
                    let a = m.args.get(3).and_then(|x| eval_f32(&x.value)).unwrap_or(0.5);
                    overlay_color = Some(UiColorProp { r, g, b, a, call_span });
                }
                "surface" if m.args.len() >= 3 => {
                    let r = eval_f32(&m.args[0].value).unwrap_or(0.12);
                    let g = eval_f32(&m.args[1].value).unwrap_or(0.14);
                    let b = eval_f32(&m.args[2].value).unwrap_or(0.20);
                    let a = m.args.get(3).and_then(|x| eval_f32(&x.value)).unwrap_or(0.9);
                    surface_color = Some(UiColorProp { r, g, b, a, call_span });
                }
                "hoveredSurface" if m.args.len() >= 3 => {
                    let r = eval_f32(&m.args[0].value).unwrap_or(0.20);
                    let g = eval_f32(&m.args[1].value).unwrap_or(0.24);
                    let b = eval_f32(&m.args[2].value).unwrap_or(0.34);
                    let a = m.args.get(3).and_then(|x| eval_f32(&x.value)).unwrap_or(0.95);
                    hovered_surface_color = Some(UiColorProp { r, g, b, a, call_span });
                }
                "tint" if m.args.len() >= 3 => {
                    let r = eval_f32(&m.args[0].value).unwrap_or(1.0);
                    let g = eval_f32(&m.args[1].value).unwrap_or(1.0);
                    let b = eval_f32(&m.args[2].value).unwrap_or(1.0);
                    let a = m.args.get(3).and_then(|x| eval_f32(&x.value)).unwrap_or(1.0);
                    tint_color = Some(UiColorProp { r, g, b, a, call_span });
                }
                "visible" if !m.args.is_empty() => {
                    let arg = &m.args[0].value;
                    visible = Some(UiExprProp {
                        raw: self.slice(arg.span).trim().to_string(),
                        literal: extract_string_literal(arg),
                        call_span,
                        arg_span: arg.span.range(),
                    });
                }
                "enabled" if !m.args.is_empty() => {
                    let arg = &m.args[0].value;
                    enabled = Some(UiExprProp {
                        raw: self.slice(arg.span).trim().to_string(),
                        literal: extract_string_literal(arg),
                        call_span,
                        arg_span: arg.span.range(),
                    });
                }
                "buttonImage" if !m.args.is_empty() => {
                    let arg = &m.args[0].value;
                    button_image = Some(UiExprProp {
                        raw: self.slice(arg.span).trim().to_string(),
                        literal: extract_string_literal(arg),
                        call_span,
                        arg_span: arg.span.range(),
                    });
                }
                "hoveredButtonImage" if !m.args.is_empty() => {
                    let arg = &m.args[0].value;
                    hovered_button_image = Some(UiExprProp {
                        raw: self.slice(arg.span).trim().to_string(),
                        literal: extract_string_literal(arg),
                        call_span,
                        arg_span: arg.span.range(),
                    });
                }
                "backgroundImage" if !m.args.is_empty() => {
                    let arg = &m.args[0].value;
                    background_image = Some(UiExprProp {
                        raw: self.slice(arg.span).trim().to_string(),
                        literal: extract_string_literal(arg),
                        call_span,
                        arg_span: arg.span.range(),
                    });
                }
                "hovered" => {
                    if let Some(tb) = m.trailing_block {
                        hovered_image_literal = extract_first_image_literal(tb);
                    }
                }
                "pressed" => {
                    if let Some(tb) = m.trailing_block {
                        pressed_image_literal = extract_first_image_literal(tb);
                    }
                }
                "onClick" => {
                    if let Some(tb) = m.trailing_block {
                        on_click_raw = block_raw;
                        on_click_span = Some(tb.span.range());
                        on_click_call_span = Some(call_span);
                    }
                }
                _ => {}
            }
        }

        let head_arg_count = chain.root_args.len();
        let body_stmt_count = chain.trailing_block.map_or(0, |b| b.statements.len());
        let label = build_widget_label(kind, content_literal.as_deref(), content_raw.as_deref());
        let id = self.nodes.len();
        self.nodes.push(UiWidgetNode {
            id,
            parent_id: parent,
            depth,
            kind,
            callee_name: chain.callee_name,
            label,
            expr_span: chain.outer_span.range(),
            invocation_span: chain.invocation_span.range(),
            head_arg_count,
            body_stmt_count,
            block_span: chain.trailing_block.map(|b| b.span.range()),
            content_raw,
            content_literal,
            content_span,
            layout,
            effective_owners,
            font_size,
            color,
            overlay_color,
            surface_color,
            hovered_surface_color,
            tint_color,
            visible,
            enabled,
            button_image,
            hovered_button_image,
            hovered_image_literal,
            pressed_image_literal,
            background_image,
            on_click_raw,
            on_click_span,
            on_click_call_span,
            modifiers,
            helper_art,
            resolved_rect: [0.0; 4],
            containing_block_rect: [0.0; 4],
            sizing_reference_rect: [0.0; 4],
            children: Vec::new(),
        });

        if let Some(pid) = parent {
            self.nodes[pid].children.push(id);
        } else {
            self.root_ids.push(id);
        }

        if let Some(tb) = chain.trailing_block {
            self.walk_block(tb, Some(id), depth + 1);
        } else if kind == UiWidgetKind::ChoiceOptions {
            for arg in chain.root_args {
                if let ExprKind::Lambda { body, .. } = &arg.value.kind {
                    self.walk_block(body, Some(id), depth + 1);
                }
            }
        }
    }
}

fn bind_two_named_or_pos_args<'a>(
    args: &'a [hiraku_script::ast::Argument],
    name0: &str,
    name1: &str,
) -> (
    Option<&'a hiraku_script::ast::Argument>,
    Option<&'a hiraku_script::ast::Argument>,
) {
    let mut out0 = None;
    let mut out1 = None;
    let mut pos = 0usize;
    for arg in args {
        match arg.label.as_deref() {
            Some(l) if l == name0 => out0 = Some(arg),
            Some(l) if l == name1 => out1 = Some(arg),
            None => {
                if pos == 0 {
                    out0 = Some(arg);
                } else if pos == 1 {
                    out1 = Some(arg);
                }
                pos += 1;
            }
            _ => {}
        }
    }
    (out0, out1)
}

fn bind_three_named_or_pos_args<'a>(
    args: &'a [hiraku_script::ast::Argument],
    name0: &str,
    name1: &str,
    name2: &str,
) -> (
    Option<&'a hiraku_script::ast::Argument>,
    Option<&'a hiraku_script::ast::Argument>,
    Option<&'a hiraku_script::ast::Argument>,
) {
    let mut out0 = None;
    let mut out1 = None;
    let mut out2 = None;
    let mut pos = 0usize;
    for arg in args {
        match arg.label.as_deref() {
            Some(l) if l == name0 => out0 = Some(arg),
            Some(l) if l == name1 => out1 = Some(arg),
            Some(l) if l == name2 => out2 = Some(arg),
            None => {
                match pos {
                    0 => out0 = Some(arg),
                    1 => out1 = Some(arg),
                    2 => out2 = Some(arg),
                    _ => {}
                }
                pos += 1;
            }
            _ => {}
        }
    }
    (out0, out1, out2)
}

fn find_else_keyword_start(source: &str, after_then: usize, before_else_block: usize) -> usize {
    let start = after_then.min(source.len());
    let end = before_else_block.min(source.len());
    if start < end
        && let Some(rel) = source[start..end].find("else")
    {
        return start + rel;
    }
    before_else_block
}

fn block_contains_widgets(block: &Block) -> bool {
    for stmt in &block.statements {
        match stmt {
            Stmt::Expr(e)
            | Stmt::Let { value: e, .. }
            | Stmt::Assign { value: e, .. }
            | Stmt::Global { value: Some(e), .. }
            | Stmt::Return { value: Some(e), .. } => {
                if expr_contains_widget(e) {
                    return true;
                }
            }
            Stmt::While { body, .. } | Stmt::WhileLet { body, .. } => {
                if block_contains_widgets(body) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

fn expr_contains_widget(expr: &Expr) -> bool {
    if let Some(chain) = unwrap_widget_chain(expr) {
        if is_recognized_widget(&chain.callee_name) {
            return true;
        }
        if chain.trailing_block.is_some_and(block_contains_widgets) {
            return true;
        }
        if chain.root_args.iter().any(|a| expr_contains_widget(&a.value)) {
            return true;
        }
    }
    match &expr.kind {
        ExprKind::If { then_block, else_block, .. }
        | ExprKind::IfLet { then_block, else_block, .. } => {
            block_contains_widgets(then_block) || else_block.as_ref().is_some_and(block_contains_widgets)
        }
        ExprKind::When { arms, .. } => arms.iter().any(|arm| block_contains_widgets(&arm.body)),
        ExprKind::Block(b) | ExprKind::Lambda { body: b, .. } => block_contains_widgets(b),
        _ => false,
    }
}

fn extract_first_image_literal(block: &Block) -> Option<String> {
    for stmt in &block.statements {
        match stmt {
            Stmt::Expr(e) | Stmt::Return { value: Some(e), .. } => {
                if let ExprKind::If { then_block, else_block, .. }
                | ExprKind::IfLet { then_block, else_block, .. } = &e.kind
                {
                    if let Some(found) = extract_first_image_literal(then_block) {
                        return Some(found);
                    }
                    if let Some(eb) = else_block
                        && let Some(found) = extract_first_image_literal(eb)
                    {
                        return Some(found);
                    }
                }
                if let Some(chain) = unwrap_widget_chain(e) {
                    if matches!(chain.callee_name.as_str(), "image" | "art")
                        && let Some(arg0) = chain.root_args.first()
                        && let Some(lit) = extract_string_literal(&arg0.value)
                    {
                        return Some(lit);
                    }
                    if let Some(tb) = chain.trailing_block
                        && let Some(found) = extract_first_image_literal(tb)
                    {
                        return Some(found);
                    }
                }
            }
            _ => {}
        }
    }
    None
}

struct WidgetModifier<'a> {
    name: String,
    dot_span: Span,
    call_span: Span,
    args: &'a [hiraku_script::ast::Argument],
    trailing_block: Option<&'a Block>,
}

struct WidgetChain<'a> {
    callee_name: String,
    outer_span: Span,
    invocation_span: Span,
    root_args: &'a [hiraku_script::ast::Argument],
    trailing_block: Option<&'a Block>,
    modifiers: Vec<WidgetModifier<'a>>,
}

fn unwrap_widget_chain<'a>(expr: &'a Expr) -> Option<WidgetChain<'a>> {
    let mut modifiers = Vec::new();
    let mut cur = expr;
    let outer_span = expr.span;

    loop {
        match &cur.kind {
            ExprKind::Call {
                callee,
                arguments,
                trailing_block,
                ..
            } => match &callee.kind {
                ExprKind::Member { object, name } => {
                    modifiers.push(WidgetModifier {
                        name: name.clone(),
                        dot_span: Span::new(
                            object.span.end,
                            callee.span.end.saturating_sub(object.span.end) as u32,
                        ),
                        call_span: cur.span,
                        args: arguments.as_slice(),
                        trailing_block: trailing_block.as_ref(),
                    });
                    cur = object;
                }
                ExprKind::Ident(name) => {
                    modifiers.reverse();
                    return Some(WidgetChain {
                        callee_name: name.clone(),
                        outer_span,
                        invocation_span: outer_span,
                        root_args: arguments.as_slice(),
                        trailing_block: trailing_block.as_ref(),
                        modifiers,
                    });
                }
                _ => return None,
            },
            _ => return None,
        }
    }
}

fn is_passthrough_wrapper(name: &str) -> bool {
    matches!(name, "languageFont" | "advController" | "styled" | "wrap")
}

fn is_recognized_widget(name: &str) -> bool {
    ui_widget_invocation_schema(name).is_some()
}

fn extract_string_literal(expr: &Expr) -> Option<String> {
    match &expr.kind {
        ExprKind::String { value, .. } => Some(value.clone()),
        _ => None,
    }
}

fn eval_f32(expr: &Expr) -> Option<f32> {
    match &expr.kind {
        ExprKind::Integer(v) => Some(*v as f32),
        ExprKind::Number { value, .. } => Some(*value as f32),
        ExprKind::UnaryMinus(inner) => eval_f32(inner).map(|v| -v),
        ExprKind::Binary { left, op, right } => {
            let l = eval_f32(left)?;
            let r = eval_f32(right)?;
            match op {
                hiraku_script::ast::BinaryOp::Add => Some(l + r),
                hiraku_script::ast::BinaryOp::Subtract => Some(l - r),
                hiraku_script::ast::BinaryOp::Multiply => Some(l * r),
                hiraku_script::ast::BinaryOp::Divide if r.abs() > 1e-6 => Some(l / r),
                _ => None,
            }
        }
        _ => None,
    }
}

fn build_widget_label(kind: UiWidgetKind, literal: Option<&str>, raw: Option<&str>) -> String {
    let base = kind.display_name();
    if let Some(lit) = literal
        && !lit.is_empty()
    {
        let short: String = lit.chars().take(24).collect();
        return format!("{base} \"{short}\"");
    }
    if let Some(r) = raw
        && !r.is_empty()
    {
        let short: String = r.chars().take(22).collect();
        return format!("{base} ({short})");
    }
    base.to_string()
}

fn format_coord_num(v: f32) -> String {
    if (v - v.round()).abs() < 0.05 {
        format!("{}", v.round() as i64)
    } else {
        format!("{v:.2}")
    }
}

fn apply_span_replacements(source: &str, mut edits: Vec<(Range<usize>, String)>) -> String {
    edits.sort_by(|a, b| b.0.start.cmp(&a.0.start));
    let mut out = source.to_string();
    for (range, rep) in edits {
        if range.start <= range.end && range.end <= out.len() {
            out.replace_range(range, &rep);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Generalized Lossless Modifier Editing
// ---------------------------------------------------------------------------

/// Format a modifier method and user-provided argument/block syntax into valid HKS chain text.
pub fn format_modifier_call(method: &str, args_or_block: &str) -> String {
    let trimmed = args_or_block.trim();
    let spec = ui_modifier_spec(method);

    if trimmed.is_empty() {
        if let Some(s) = spec {
            if s.is_zero_arg {
                return format!(".{method}()");
            }
            if s.is_block {
                return format!(".{method} {}", s.default_syntax);
            }
            return format!(".{method}{}", s.default_syntax);
        }
        return format!(".{method}()");
    }

    if trimmed.starts_with('{') {
        return format!(".{method} {trimmed}");
    }
    if trimmed.starts_with('(') {
        return format!(".{method}{trimmed}");
    }

    if method == "onShortcut" {
        if let Some(brace_pos) = trimmed.find('{') {
            let key = trimmed[..brace_pos].trim().trim_end_matches(',');
            let body = trimmed[brace_pos..].trim();
            return format!(".onShortcut({key}) {body}");
        }
        return format!(".onShortcut({trimmed}) {{ () }}");
    }

    if spec.is_some_and(|s| s.is_block) {
        return format!(".{method} {{ {trimmed} }}");
    }

    format!(".{method}({trimmed})")
}

fn extract_shortcut_key(args_or_block: &str) -> Option<String> {
    let t = args_or_block.trim();
    let inner = t.strip_prefix('(').unwrap_or(t);
    let end = inner.find(')').or_else(|| inner.find('{'))?;
    let key = inner[..end].trim();
    (!key.is_empty()).then(|| key.to_string())
}

/// Losslessly insert or update any engine UI modifier on a widget node.
///
/// For `onShortcut`, matches an existing modifier with the same key argument so multiple
/// shortcuts on a single screen coexist cleanly.
pub fn upsert_widget_modifier(
    source: &str,
    node: &UiWidgetNode,
    method: &str,
    args_or_block: &str,
) -> String {
    if node.kind.is_control_flow() {
        return source.to_string();
    }
    let formatted = format_modifier_call(method, args_or_block);

    let existing = if method == "onShortcut" {
        let want_key = extract_shortcut_key(args_or_block);
        want_key.and_then(|k| {
            node.modifiers
                .iter()
                .find(|m| m.method == "onShortcut" && m.args_raw.trim() == k)
        })
    } else {
        node.modifiers.iter().find(|m| m.method == method)
    };

    if let Some(existing_mod) = existing {
        apply_span_replacements(source, vec![(existing_mod.call_span.clone(), formatted)])
    } else {
        apply_span_replacements(source, vec![(node.expr_span.end..node.expr_span.end, formatted)])
    }
}

/// Losslessly update a specific parsed `UiModifier` instance in place.
pub fn upsert_widget_modifier_at(
    source: &str,
    modifier: &UiModifier,
    args_or_block: &str,
) -> String {
    let formatted = format_modifier_call(&modifier.method, args_or_block);
    apply_span_replacements(source, vec![(modifier.call_span.clone(), formatted)])
}

/// Losslessly remove the first modifier with the given method name from a widget node.
pub fn remove_widget_modifier(source: &str, node: &UiWidgetNode, method: &str) -> String {
    let Some(m) = node.modifiers.iter().find(|m| m.method == method) else {
        return source.to_string();
    };
    remove_widget_modifier_at(source, m)
}

/// Losslessly remove a specific parsed `UiModifier` instance from the source.
pub fn remove_widget_modifier_at(source: &str, modifier: &UiModifier) -> String {
    let mut range = modifier.call_span.clone();
    range.start = range.start.min(source.len());
    range.end = range.end.min(source.len());
    // If this modifier occupies its own chained line, remove the whole line cleanly.
    let line_start = source[..range.start].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let line_end = source[range.end..]
        .find('\n')
        .map(|i| range.end + i + 1)
        .unwrap_or(source.len());
    if source[line_start..range.start].trim().is_empty()
        && source[range.end..line_end].trim().is_empty()
    {
        range = line_start..line_end;
    }
    apply_span_replacements(source, vec![(range, String::new())])
}

// ---------------------------------------------------------------------------
// Lossless Module Outline Editors (Screen Params, Close Callback, Imports, State Vars, Helpers)
// ---------------------------------------------------------------------------

/// Collects distinct string-literal texture IDs referenced by `image("...")` / `art("...")`
/// calls in `source` so the live UI preview solver can query real intrinsic image dimensions.
pub fn collect_ui_image_texture_ids(source: &str) -> Vec<String> {
    let Ok(program) = hiraku_script::parse_program(source) else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    fn visit_block(block: &Block, ids: &mut Vec<String>) {
        for stmt in &block.statements {
            visit_stmt(stmt, ids);
        }
    }
    fn visit_stmt(stmt: &Stmt, ids: &mut Vec<String>) {
        match stmt {
            Stmt::Function { body, .. } => visit_block(body, ids),
            Stmt::Expr(e)
            | Stmt::Let { value: e, .. }
            | Stmt::LetTuple { value: e, .. }
            | Stmt::LetDestructure { value: e, .. } => visit_expr(e, ids),
            Stmt::Global { value: Some(e), .. } | Stmt::Return { value: Some(e), .. } => {
                visit_expr(e, ids)
            }
            Stmt::Assign { target, value, .. } => {
                visit_expr(target, ids);
                visit_expr(value, ids);
            }
            Stmt::While { condition, body, .. } => {
                visit_expr(condition, ids);
                visit_block(body, ids);
            }
            Stmt::WhileLet { clauses, body, .. } => {
                for clause in clauses {
                    match clause {
                        hiraku_script::IfLetClause::Let { value, .. }
                        | hiraku_script::IfLetClause::Condition(value) => visit_expr(value, ids),
                    }
                }
                visit_block(body, ids);
            }
            _ => {}
        }
    }
    fn visit_expr(expr: &Expr, ids: &mut Vec<String>) {
        match &expr.kind {
            ExprKind::Call {
                callee,
                arguments,
                trailing_block,
                ..
            } => {
                if let ExprKind::Ident(name) = &callee.kind
                    && matches!(name.as_str(), "image" | "art")
                    && let Some(arg0) = arguments.first()
                    && let Some(lit) = extract_string_literal(&arg0.value)
                    && !lit.is_empty()
                    && !ids.contains(&lit)
                {
                    ids.push(lit);
                }
                visit_expr(callee, ids);
                for arg in arguments {
                    visit_expr(&arg.value, ids);
                }
                if let Some(b) = trailing_block {
                    visit_block(b, ids);
                }
            }
            ExprKind::Block(b) | ExprKind::Lambda { body: b, .. } => visit_block(b, ids),
            ExprKind::If {
                condition,
                then_block,
                else_block,
            } => {
                visit_expr(condition, ids);
                visit_block(then_block, ids);
                if let Some(eb) = else_block {
                    visit_block(eb, ids);
                }
            }
            ExprKind::IfLet {
                clauses,
                then_block,
                else_block,
            } => {
                for clause in clauses {
                    match clause {
                        hiraku_script::IfLetClause::Let { value, .. }
                        | hiraku_script::IfLetClause::Condition(value) => visit_expr(value, ids),
                    }
                }
                visit_block(then_block, ids);
                if let Some(eb) = else_block {
                    visit_block(eb, ids);
                }
            }
            ExprKind::When { value, arms } => {
                visit_expr(value, ids);
                for arm in arms {
                    if let Some(guard) = &arm.guard {
                        visit_expr(guard, ids);
                    }
                    visit_block(&arm.body, ids);
                }
            }
            ExprKind::Member { object, .. }
            | ExprKind::SafeMember { object, .. }
            | ExprKind::TupleIndex { object, .. } => visit_expr(object, ids),
            _ => {}
        }
    }
    for stmt in &program.statements {
        visit_stmt(stmt, &mut ids);
    }
    ids
}

/// Parses a `.{ a: Int, b: String }` record type into `(field_name, field_type)` pairs using
/// the real HKS parser so comments, defaults, attributes, and nested record/generic types are
/// handled accurately without naive string splitting.
pub fn parse_modal_record_props_fields(raw_props_type: &str) -> Option<Vec<(String, String)>> {
    let trimmed = raw_props_type.trim();
    if !trimmed.starts_with(".{") {
        return None;
    }
    let probe = format!("type __ModalPropsProbe = {trimmed}\n");
    let program = hiraku_script::parse_program(&probe).ok()?;
    let Stmt::TypeAlias { ty, .. } = program.statements.first()? else {
        return None;
    };
    let TypeExprKind::Record(fields) = &ty.kind else {
        return None;
    };
    Some(
        fields
            .iter()
            .map(|f| {
                (
                    f.name.clone(),
                    slice_span(&probe, f.ty.span).trim().to_string(),
                )
            })
            .collect(),
    )
}

fn format_modal_record_props(fields: &[(String, String)]) -> String {
    if fields.is_empty() {
        return "Unit".to_string();
    }
    let joined = fields
        .iter()
        .map(|(k, v)| format!("{k}: {v}"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(".{{ {joined} }}")
}

/// Computes a deletion range for one comma-separated item inside `container_span` (such as a
/// parameter in `(...)`, a context parameter in `@:context(...)`, or a field in `.{ ... }`),
/// removing the associated separator comma without eating sibling comments.
fn remove_comma_separated_item(
    source: &str,
    container_span: &Range<usize>,
    item_span: &Range<usize>,
) -> Range<usize> {
    let c_start = container_span.start.min(source.len());
    let c_end = container_span.end.min(source.len());
    let i_start = item_span.start.min(source.len());
    let i_end = item_span.end.min(source.len());

    let after = &source[i_end..c_end];
    let ws_before_comma = after.len() - after.trim_start_matches([' ', '\t', '\r', '\n']).len();
    if after[ws_before_comma..].starts_with(',') {
        let after_comma = &after[ws_before_comma + 1..];
        let ws_after_comma = after_comma.len()
            - after_comma
                .trim_start_matches([' ', '\t', '\r', '\n'])
                .len();
        return i_start..(i_end + ws_before_comma + 1 + ws_after_comma);
    }

    let before = &source[c_start..i_start];
    let trimmed_before = before.trim_end_matches([' ', '\t', '\r', '\n']);
    if let Some(without_comma) = trimmed_before.strip_suffix(',') {
        return (c_start + without_comma.len())..i_end;
    }

    i_start..i_end
}

fn block_references_any_ident(block: &Block, names: &[&str]) -> bool {
    block
        .statements
        .iter()
        .any(|s| stmt_references_any_ident(s, names))
}

fn stmt_references_any_ident(stmt: &Stmt, names: &[&str]) -> bool {
    match stmt {
        Stmt::Expr(e) => expr_references_any_ident(e, names),
        Stmt::Return { value, .. } => value
            .as_ref()
            .is_some_and(|e| expr_references_any_ident(e, names)),
        Stmt::Let { value, .. }
        | Stmt::LetTuple { value, .. }
        | Stmt::LetDestructure { value, .. } => expr_references_any_ident(value, names),
        Stmt::Global { value, .. } => value
            .as_ref()
            .is_some_and(|e| expr_references_any_ident(e, names)),
        Stmt::Assign { target, value, .. } => {
            expr_references_any_ident(target, names) || expr_references_any_ident(value, names)
        }
        Stmt::While { condition, body, .. } => {
            expr_references_any_ident(condition, names) || block_references_any_ident(body, names)
        }
        Stmt::WhileLet { clauses, body, .. } => {
            clauses.iter().any(|clause| match clause {
                hiraku_script::IfLetClause::Let { value, .. }
                | hiraku_script::IfLetClause::Condition(value) => {
                    expr_references_any_ident(value, names)
                }
            }) || block_references_any_ident(body, names)
        }
        Stmt::Function { body, .. } => block_references_any_ident(body, names),
        _ => false,
    }
}

fn expr_references_any_ident(expr: &Expr, names: &[&str]) -> bool {
    match &expr.kind {
        ExprKind::Ident(id) => names.iter().any(|n| *n == id),
        ExprKind::String { interpolations, .. } => interpolations
            .iter()
            .any(|e| expr_references_any_ident(e, names)),
        ExprKind::UnaryMinus(e)
        | ExprKind::Not(e)
        | ExprKind::NonNull(e)
        | ExprKind::Cast { value: e, .. }
        | ExprKind::Member { object: e, .. }
        | ExprKind::SafeMember { object: e, .. }
        | ExprKind::TupleIndex { object: e, .. } => expr_references_any_ident(e, names),
        ExprKind::Binary { left, right, .. }
        | ExprKind::Elvis {
            value: left,
            fallback: right,
        } => expr_references_any_ident(left, names) || expr_references_any_ident(right, names),
        ExprKind::Tuple(items) | ExprKind::List(items) => {
            items.iter().any(|e| expr_references_any_ident(e, names))
        }
        ExprKind::StructLiteral(fields) | ExprKind::TypedStructLiteral { fields, .. } => fields
            .iter()
            .any(|f| expr_references_any_ident(&f.value, names)),
        ExprKind::Block(b) | ExprKind::Lambda { body: b, .. } => {
            block_references_any_ident(b, names)
        }
        ExprKind::If {
            condition,
            then_block,
            else_block,
        } => {
            expr_references_any_ident(condition, names)
                || block_references_any_ident(then_block, names)
                || else_block
                    .as_ref()
                    .is_some_and(|b| block_references_any_ident(b, names))
        }
        ExprKind::IfLet {
            clauses,
            then_block,
            else_block,
        } => {
            clauses.iter().any(|clause| match clause {
                hiraku_script::IfLetClause::Let { value, .. }
                | hiraku_script::IfLetClause::Condition(value) => {
                    expr_references_any_ident(value, names)
                }
            }) || block_references_any_ident(then_block, names)
                || else_block
                    .as_ref()
                    .is_some_and(|b| block_references_any_ident(b, names))
        }
        ExprKind::When { value, arms } => {
            expr_references_any_ident(value, names)
                || arms.iter().any(|a| {
                    a.guard
                        .as_ref()
                        .is_some_and(|g| expr_references_any_ident(g, names))
                        || block_references_any_ident(&a.body, names)
                })
        }
        ExprKind::Call {
            callee,
            arguments,
            trailing_block,
            ..
        } => {
            expr_references_any_ident(callee, names)
                || arguments
                    .iter()
                    .any(|a| expr_references_any_ident(&a.value, names))
                || trailing_block
                    .as_ref()
                    .is_some_and(|b| block_references_any_ident(b, names))
        }
        _ => false,
    }
}

fn entry_body_references_params(source: &str, body_span: &Range<usize>, params: &[&UiParamDecl]) -> bool {
    if params.is_empty() {
        return false;
    }
    let Some(body_src) = source.get(body_span.clone()) else {
        return true;
    };
    let probe = format!("fn __body_check() {body_src}\n");
    let Ok(program) = hiraku_script::parse_program(&probe) else {
        // Fail closed when body cannot be parsed cleanly.
        return true;
    };
    let names: Vec<&str> = params.iter().map(|p| p.name.as_str()).collect();
    match program.statements.first() {
        Some(Stmt::Function { body, .. }) => block_references_any_ident(body, &names),
        _ => true,
    }
}

fn remove_modal_from_context_attr(
    source: &str,
    attr_span: &Range<usize>,
    param_span: &Range<usize>,
    sibling_count: usize,
) -> Range<usize> {
    if sibling_count == 0 {
        let start = attr_span.start.min(source.len());
        let end = attr_span.end.min(source.len());
        let line_start = source[..start].rfind('\n').map(|i| i + 1).unwrap_or(0);
        let line_end_no_nl = source[end..]
            .find('\n')
            .map(|i| end + i)
            .unwrap_or(source.len());
        if source[line_start..start].trim().is_empty()
            && source[end..line_end_no_nl].trim().is_empty()
        {
            let line_end = if line_end_no_nl < source.len() {
                line_end_no_nl + 1
            } else {
                line_end_no_nl
            };
            return line_start..line_end;
        }
        let mut inline_end = end;
        for ch in source[end..].chars() {
            if ch == ' ' || ch == '\t' {
                inline_end += ch.len_utf8();
            } else {
                break;
            }
        }
        return start..inline_end;
    }

    remove_comma_separated_item(source, attr_span, param_span)
}

fn insert_context_modal_attr(
    source: &str,
    decl_start: usize,
    formatted_modal: &str,
) -> (Range<usize>, String) {
    let pos = decl_start.min(source.len());
    let line_start = source[..pos].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let prefix = &source[line_start..pos];
    let indent = if prefix.chars().all(|c| c == ' ' || c == '\t') {
        prefix
    } else {
        ""
    };
    (
        pos..pos,
        format!("@:context({formatted_modal})\n{indent}"),
    )
}

/// Add or update a typed parameter on an exported UI entry point (e.g. `page: Int`).
///
/// For modal components (`@:context(modal: Modal<P, R>) global fn view() -> UiNode`), this NEVER
/// emits an invalid regular parameter — it patches `P` inside `@:context(<name>: Modal<P, R>)`
/// using exact AST spans so the declared modal identifier (including `close`), sibling contexts,
/// and comments are preserved untouched.
pub fn upsert_entry_param(
    source: &str,
    entry: &UiEntryPointDecl,
    param_name: &str,
    param_type: &str,
) -> String {
    let name = param_name.trim();
    if name.is_empty() {
        return source.to_string();
    }
    let ty = param_type.trim();
    let ty_str = if ty.is_empty() { "String" } else { ty };

    if let Some(ret_ty) = entry.close_return_type.as_deref() {
        // Prefer in-place AST span edits inside `Modal<P, R>` when this is a contextual modal so
        // the declared modal context name (e.g. `close` or `modal`) and any comments survive!
        if entry.modal_context_param_span.is_some()
            && let Some(p_span) = &entry.modal_props_span
        {
            if let Some(fields) = &entry.modal_props_record_fields {
                if let Some(existing) = fields.iter().find(|f| f.name == name) {
                    return apply_span_replacements(
                        source,
                        vec![(existing.ty_span.clone(), ty_str.to_string())],
                    );
                }
                if let Some(last) = fields.last() {
                    let after_last = source.get(last.span.end..p_span.end).unwrap_or("");
                    let trimmed_after = after_last.trim_start_matches([' ', '\t', '\r', '\n']);
                    if let Some(rest_after_comma) = trimmed_after.strip_prefix(',') {
                        let comma_offset = last.span.end
                            + (after_last.len() - trimmed_after.len())
                            + 1;
                        let sep = if rest_after_comma.starts_with('\n')
                            || rest_after_comma.starts_with("\r\n")
                        {
                            "\n    "
                        } else {
                            " "
                        };
                        return apply_span_replacements(
                            source,
                            vec![(comma_offset..comma_offset, format!("{sep}{name}: {ty_str}"))],
                        );
                    }
                    return apply_span_replacements(
                        source,
                        vec![(last.span.end..last.span.end, format!(", {name}: {ty_str}"))],
                    );
                }
                return apply_span_replacements(
                    source,
                    vec![(p_span.clone(), format!(".{{ {name}: {ty_str} }}"))],
                );
            }

            let existing_p = entry
                .modal_props_type
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Unit");
            let next_p = if existing_p == "Unit" || existing_p == "()" {
                format_modal_record_props(&[(name.to_string(), ty_str.to_string())])
            } else if name == "props" || name == "value" {
                ty_str.to_string()
            } else {
                format_modal_record_props(&[
                    ("value".to_string(), existing_p.to_string()),
                    (name.to_string(), ty_str.to_string()),
                ])
            };
            return apply_span_replacements(source, vec![(p_span.clone(), next_p)]);
        }

        // Preserve declared context name verbatim when contextual; only default to `"modal"` when
        // migrating a legacy parameter.
        let modal_name = if entry.modal_context_param_span.is_some() {
            entry.modal_param_name.as_deref().unwrap_or("modal")
        } else {
            "modal"
        };
        let existing_p = entry
            .modal_props_type
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Unit");

        let next_p = if existing_p == "Unit" || existing_p == "()" {
            format_modal_record_props(&[(name.to_string(), ty_str.to_string())])
        } else if let Some(mut fields) = parse_modal_record_props_fields(existing_p) {
            if let Some(existing) = fields.iter_mut().find(|(k, _)| k == name) {
                existing.1 = ty_str.to_string();
            } else {
                fields.push((name.to_string(), ty_str.to_string()));
            }
            format_modal_record_props(&fields)
        } else if name == "props" || name == "value" {
            ty_str.to_string()
        } else {
            format_modal_record_props(&[
                ("value".to_string(), existing_p.to_string()),
                (name.to_string(), ty_str.to_string()),
            ])
        };

        let formatted = format!("{modal_name}: Modal<{next_p}, {ret_ty}>");
        if let Some(cp_span) = &entry.modal_context_param_span {
            return apply_span_replacements(source, vec![(cp_span.clone(), formatted)]);
        }
        // Legacy modal migration: only strip the legacy modal param span (never unrelated params).
        let mut edits = vec![insert_context_modal_attr(source, entry.decl_start, &formatted)];
        if let Some(legacy_span) = &entry.legacy_modal_param_span {
            let del = remove_comma_separated_item(source, &entry.params_span, legacy_span);
            edits.push((del, String::new()));
        }
        return apply_span_replacements(source, edits);
    }

    // Non-modal entry: patch existing parameter's type span or append after last param AST span.
    if let Some(existing) = entry.params.iter().find(|p| p.name == name) {
        if let Some(ty_span) = &existing.ty_span {
            if !ty.is_empty() {
                return apply_span_replacements(source, vec![(ty_span.clone(), ty.to_string())]);
            }
            return source.to_string();
        }
        if !ty.is_empty() {
            return apply_span_replacements(
                source,
                vec![(existing.span.end..existing.span.end, format!(": {ty}"))],
            );
        }
        return source.to_string();
    }

    let rendered = if ty.is_empty() {
        name.to_string()
    } else {
        format!("{name}: {ty}")
    };
    if let Some(last) = entry.params.last() {
        apply_span_replacements(
            source,
            vec![(last.span.end..last.span.end, format!(", {rendered}"))],
        )
    } else {
        apply_span_replacements(source, vec![(entry.params_span.clone(), rendered)])
    }
}

/// Remove a parameter (or modal prop field inside `@:context(<name>: Modal<.{ ... }, R>)`) by name
/// from an exported UI entry point using exact AST spans.
pub fn remove_entry_param(source: &str, entry: &UiEntryPointDecl, param_name: &str) -> String {
    if let Some(ret_ty) = entry.close_return_type.as_deref() {
        if entry.modal_context_param_span.is_some()
            && let Some(p_span) = &entry.modal_props_span
        {
            if let Some(fields) = &entry.modal_props_record_fields {
                let Some(target) = fields.iter().find(|f| f.name == param_name) else {
                    return source.to_string();
                };
                if fields.len() <= 1 {
                    return apply_span_replacements(source, vec![(p_span.clone(), "Unit".into())]);
                }
                let del = remove_comma_separated_item(source, p_span, &target.span);
                return apply_span_replacements(source, vec![(del, String::new())]);
            }
            let existing_p = entry
                .modal_props_type
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Unit");
            if existing_p != "Unit" && existing_p != "()" && param_name == "props" {
                return apply_span_replacements(source, vec![(p_span.clone(), "Unit".into())]);
            }
            return source.to_string();
        }

        let modal_name = if entry.modal_context_param_span.is_some() {
            entry.modal_param_name.as_deref().unwrap_or("modal")
        } else {
            "modal"
        };
        let existing_p = entry
            .modal_props_type
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Unit");

        let next_p = if let Some(mut fields) = parse_modal_record_props_fields(existing_p) {
            let before = fields.len();
            fields.retain(|(k, _)| k != param_name);
            if fields.len() == before {
                return source.to_string();
            }
            format_modal_record_props(&fields)
        } else if existing_p != "Unit" && existing_p != "()" && param_name == "props" {
            "Unit".to_string()
        } else {
            return source.to_string();
        };

        let formatted = format!("{modal_name}: Modal<{next_p}, {ret_ty}>");
        if let Some(cp_span) = &entry.modal_context_param_span {
            return apply_span_replacements(source, vec![(cp_span.clone(), formatted)]);
        }
        let mut edits = vec![insert_context_modal_attr(source, entry.decl_start, &formatted)];
        if let Some(legacy_span) = &entry.legacy_modal_param_span {
            let del = remove_comma_separated_item(source, &entry.params_span, legacy_span);
            edits.push((del, String::new()));
        }
        return apply_span_replacements(source, edits);
    }

    let Some(target) = entry.params.iter().find(|p| p.name == param_name) else {
        return source.to_string();
    };
    let del = remove_comma_separated_item(source, &entry.params_span, &target.span);
    apply_span_replacements(source, vec![(del, String::new())])
}

/// Set or remove the `@:context(<name>: Modal<P, R>)` attribute on an exported UI entry.
///
/// - `None`: removes `@:context(<name>: Modal<...>)` (or a legacy modal-typed parameter identified
///   strictly by its AST span — NEVER deleting unrelated ordinary parameters named `modal`/`close`).
/// - `Some(ty)` on an existing contextual modal: patches ONLY the `R` type argument span, preserving
///   the declared modal context name (e.g. `close`), props `P` with any comments, and all siblings.
/// - `Some(ty)` on a non-modal / legacy entry: converts regular parameters into `Modal<.{ ... }, R>`
///   ONLY when every ordinary parameter is typed, has no default/attributes, and is not referenced
///   directly in the function body; otherwise refuses destructive silent conversion.
pub fn set_entry_close_callback(
    source: &str,
    entry: &UiEntryPointDecl,
    close_result_type: Option<&str>,
) -> String {
    let non_modal_params: Vec<&UiParamDecl> = entry
        .params
        .iter()
        .filter(|p| {
            entry
                .legacy_modal_param_span
                .as_ref()
                .is_none_or(|ls| *ls != p.span)
        })
        .collect();

    let Some(raw_ty) = close_result_type else {
        let mut edits = Vec::new();
        if let (Some(attr_span), Some(cp_span)) = (
            &entry.modal_context_attr_span,
            &entry.modal_context_param_span,
        ) {
            let remove_span = remove_modal_from_context_attr(
                source,
                attr_span,
                cp_span,
                entry.modal_context_sibling_count,
            );
            edits.push((remove_span, String::new()));
        }
        if let Some(legacy_span) = &entry.legacy_modal_param_span {
            let del = remove_comma_separated_item(source, &entry.params_span, legacy_span);
            edits.push((del, String::new()));
        }
        if edits.is_empty() {
            return source.to_string();
        }
        return apply_span_replacements(source, edits);
    };

    let trimmed = raw_ty.trim();
    let ret_ty = if trimmed.is_empty() || trimmed == "Unit" || trimmed == "()" {
        "Unit"
    } else {
        trimmed
    };

    // Already a contextual modal: patch ONLY `R` (or `cp_span` preserving the exact context name)
    // and NEVER touch unrelated ordinary parameters!
    if let Some(cp_span) = &entry.modal_context_param_span {
        if let Some(r_span) = &entry.modal_return_span {
            return apply_span_replacements(source, vec![(r_span.clone(), ret_ty.to_string())]);
        }
        let modal_name = entry.modal_param_name.as_deref().unwrap_or("modal");
        let props_ty = entry
            .modal_props_type
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Unit");
        let formatted = format!("{modal_name}: Modal<{props_ty}, {ret_ty}>");
        return apply_span_replacements(source, vec![(cp_span.clone(), formatted)]);
    }

    // Converting a non-modal or legacy-modal entry into `@:context(modal: Modal<P, R>)`:
    // Refuse to silently discard regular parameters that lack a type annotation, have defaults or
    // attributes, or are referenced directly by identifier in the function body.
    if !non_modal_params.is_empty() {
        let all_convertible = non_modal_params
            .iter()
            .all(|p| p.ty_raw.as_deref().is_some_and(|t| !t.trim().is_empty()) && !p.has_default_or_attrs);
        if !all_convertible || entry_body_references_params(source, &entry.body_span, &non_modal_params) {
            return source.to_string();
        }
    }

    let props_ty = if !non_modal_params.is_empty() {
        let fields: Vec<(String, String)> = non_modal_params
            .iter()
            .map(|p| {
                (
                    p.name.clone(),
                    p.ty_raw
                        .as_deref()
                        .unwrap_or("String")
                        .trim()
                        .to_string(),
                )
            })
            .collect();
        format_modal_record_props(&fields)
    } else if let Some(existing_p) = entry
        .modal_props_type
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        existing_p.to_string()
    } else {
        "Unit".to_string()
    };

    let formatted = format!("modal: Modal<{props_ty}, {ret_ty}>");
    let mut edits = vec![insert_context_modal_attr(source, entry.decl_start, &formatted)];
    if !entry.params_span.is_empty() {
        edits.push((entry.params_span.clone(), String::new()));
    }
    apply_span_replacements(source, edits)
}

fn expand_decl_span_start(source: &str, span: Range<usize>) -> Range<usize> {
    let mut start = span.start.min(source.len());
    let end = span.end.min(source.len());
    let line_start = source[..start].rfind('\n').map(|i| i + 1).unwrap_or(0);
    if source[line_start..start].trim() == "global" {
        start = line_start
            + source[line_start..start]
                .find("global")
                .unwrap_or(0);
    }
    start..end
}

fn full_span_line_range(source: &str, span: Range<usize>) -> Range<usize> {
    let expanded = expand_decl_span_start(source, span);
    let mut start = expanded.start;
    let mut end = expanded.end;
    let line_start = source[..start].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let line_end = source[end..]
        .find('\n')
        .map(|i| end + i + 1)
        .unwrap_or(source.len());
    if source[line_start..start].trim().is_empty() && source[end..line_end].trim().is_empty() {
        start = line_start;
        end = line_end;
    }
    start..end
}

/// Losslessly delete any top-level outline declaration (import, state var, or helper function).
pub fn remove_outline_span(source: &str, span: Range<usize>) -> String {
    let range = full_span_line_range(source, span);
    apply_span_replacements(source, vec![(range, String::new())])
}

/// Losslessly insert a top-level `@module` destructuring import (`let .{ names } = @mod`).
pub fn add_module_import(
    source: &str,
    outline: &UiModuleOutline,
    names: &str,
    module_ref: &str,
) -> String {
    let mod_trimmed = module_ref.trim();
    if mod_trimmed.is_empty() {
        return source.to_string();
    }
    let normalized_mod = if mod_trimmed.starts_with('@') {
        mod_trimmed.to_string()
    } else {
        format!("@{mod_trimmed}")
    };
    let clean_names = names
        .trim()
        .strip_prefix(".{")
        .unwrap_or(names.trim())
        .strip_suffix('}')
        .unwrap_or(names.trim())
        .trim();
    let stmt_line = if clean_names.is_empty() {
        let alias = normalized_mod
            .rsplit('.')
            .next()
            .unwrap_or("mod_ref")
            .trim_start_matches('@');
        format!("let {alias} = {normalized_mod}\n")
    } else {
        format!("let .{{ {clean_names} }} = {normalized_mod}\n")
    };

    let insert_at = outline
        .imports
        .last()
        .map(|imp| full_span_line_range(source, imp.span.clone()).end)
        .unwrap_or(0);
    let mut out = source.to_string();
    if insert_at > 0 && !out[..insert_at].ends_with('\n') {
        out.insert(insert_at, '\n');
        out.insert_str(insert_at + 1, &stmt_line);
    } else {
        out.insert_str(insert_at, &stmt_line);
    }
    out
}

/// Losslessly insert a top-level `global var` / `let` state declaration.
pub fn add_module_state_var(
    source: &str,
    outline: &UiModuleOutline,
    is_global: bool,
    mutable: bool,
    name: &str,
    ty: Option<&str>,
    initial_value: &str,
) -> String {
    let var_name = name.trim();
    if var_name.is_empty() {
        return source.to_string();
    }
    let val = initial_value.trim();
    let decl_line = format_state_var_decl(is_global, mutable, var_name, ty, val);

    let insert_at = outline
        .state_vars
        .last()
        .map(|v| full_span_line_range(source, v.span.clone()).end)
        .or_else(|| {
            outline
                .imports
                .last()
                .map(|i| full_span_line_range(source, i.span.clone()).end)
        })
        .unwrap_or(0);

    let mut out = source.to_string();
    if insert_at > 0 && !out[..insert_at].ends_with('\n') {
        out.insert(insert_at, '\n');
        out.insert_str(insert_at + 1, &decl_line);
    } else {
        out.insert_str(insert_at, &decl_line);
    }
    out
}

/// Losslessly update an existing module state declaration in place.
pub fn update_module_state_var(
    source: &str,
    var: &UiStateVarDecl,
    name: &str,
    ty: Option<&str>,
    initial_value: &str,
) -> String {
    let var_name = name.trim();
    if var_name.is_empty() {
        return source.to_string();
    }
    let line = format_state_var_decl(
        var.is_global,
        var.mutable,
        var_name,
        ty,
        initial_value.trim(),
    );
    let trimmed_line = line.trim_end_matches('\n').to_string();
    let span = expand_decl_span_start(source, var.span.clone());
    apply_span_replacements(source, vec![(span, trimmed_line)])
}

fn format_state_var_decl(
    is_global: bool,
    mutable: bool,
    name: &str,
    ty: Option<&str>,
    initial_value: &str,
) -> String {
    let prefix = match (is_global, mutable) {
        (true, true) => "global var",
        (true, false) => "global let",
        (false, true) => "var",
        (false, false) => "let",
    };
    let ty_part = ty
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(|t| format!(": {t}"))
        .unwrap_or_default();
    let val_part = if initial_value.is_empty() {
        String::new()
    } else {
        format!(" = {initial_value}")
    };
    format!("{prefix} {name}{ty_part}{val_part}\n")
}

/// Losslessly insert a top-level helper function (`fn` or `global fn`) above the first exported UI
/// entry point (or at the end of the file).
pub fn add_helper_function(
    source: &str,
    outline: &UiModuleOutline,
    exported: bool,
    name: &str,
    params: &str,
    return_type: &str,
    body: &str,
) -> String {
    let fn_name = name.trim();
    if fn_name.is_empty() {
        return source.to_string();
    }
    let fn_src = format_helper_fn_decl(exported, fn_name, params, return_type, body);

    let insert_at = outline
        .entries
        .first()
        .map(|e| full_span_line_range(source, e.span.clone()).start)
        .unwrap_or(source.len());

    let mut out = source.to_string();
    let mut snippet = fn_src;
    if insert_at > 0 && !out[..insert_at].ends_with('\n') {
        snippet.insert(0, '\n');
    }
    snippet.push('\n');
    out.insert_str(insert_at, &snippet);
    out
}

/// Losslessly update an existing top-level helper function in place, preserving any leading
/// `@:...` attributes (such as `@:context(...)`) above `decl_start`.
pub fn update_helper_function(
    source: &str,
    helper: &UiHelperFnDecl,
    exported: bool,
    name: &str,
    params: &str,
    return_type: &str,
    body: &str,
) -> String {
    let fn_name = name.trim();
    if fn_name.is_empty() {
        return source.to_string();
    }
    let fn_src = format_helper_fn_decl(exported, fn_name, params, return_type, body);
    let span = helper.decl_start.min(source.len())..helper.span.end.min(source.len());
    apply_span_replacements(
        source,
        vec![(span, fn_src.trim_end_matches('\n').to_string())],
    )
}

fn format_helper_fn_decl(
    exported: bool,
    name: &str,
    params: &str,
    return_type: &str,
    body: &str,
) -> String {
    let kw = if exported { "global fn" } else { "fn" };
    let ret = return_type.trim();
    let ret_part = if ret.is_empty() {
        String::new()
    } else {
        format!(" -> {ret}")
    };
    let body_trimmed = body.trim();
    let inner = if body_trimmed.is_empty() {
        "    ()".to_string()
    } else {
        body_trimmed
            .lines()
            .map(|l| format!("    {}", l.trim()))
            .collect::<Vec<_>>()
            .join("\n")
    };
    format!("{kw} {name}({}){ret_part} {{\n{inner}\n}}\n", params.trim())
}

// ---------------------------------------------------------------------------
// Existing Typed Lossless Property Editors
// ---------------------------------------------------------------------------

/// Losslessly update a widget's primary text, image asset, or control-flow condition expression.
pub fn update_widget_content(source: &str, node: &UiWidgetNode, new_expr: &str) -> String {
    let trimmed = new_expr.trim();
    if trimmed.is_empty() {
        return source.to_string();
    }
    if let Some(span) = &node.content_span {
        return apply_span_replacements(source, vec![(span.clone(), trimmed.to_string())]);
    }
    source.to_string()
}

/// Losslessly update or append `.fontSize(v)` on a widget.
pub fn update_widget_font_size(source: &str, node: &UiWidgetNode, new_size: f32) -> String {
    let clamped = new_size.clamp(8.0, 240.0);
    let rep = format!(".fontSize({})", format_coord_num(clamped));
    if let Some(fs) = &node.font_size {
        apply_span_replacements(source, vec![(fs.call_span.clone(), rep)])
    } else {
        apply_span_replacements(source, vec![(node.expr_span.end..node.expr_span.end, rep)])
    }
}

/// Losslessly update or append `.color(r, g, b, a)` on a widget.
pub fn update_widget_color(
    source: &str,
    node: &UiWidgetNode,
    r: f32,
    g: f32,
    b: f32,
    a: f32,
) -> String {
    let rep = format!(
        ".color({:.3}, {:.3}, {:.3}, {:.3})",
        r.clamp(0.0, 1.0),
        g.clamp(0.0, 1.0),
        b.clamp(0.0, 1.0),
        a.clamp(0.0, 1.0)
    );
    if let Some(c) = &node.color {
        apply_span_replacements(source, vec![(c.call_span.clone(), rep)])
    } else {
        apply_span_replacements(source, vec![(node.expr_span.end..node.expr_span.end, rep)])
    }
}

/// Losslessly update or append `.visible(expr)` on a widget.
pub fn update_widget_visible(source: &str, node: &UiWidgetNode, new_expr: &str) -> String {
    let trimmed = new_expr.trim();
    if trimmed.is_empty() {
        if let Some(v) = &node.visible {
            return apply_span_replacements(source, vec![(v.call_span.clone(), String::new())]);
        }
        return source.to_string();
    }
    if let Some(v) = &node.visible {
        apply_span_replacements(source, vec![(v.arg_span.clone(), trimmed.to_string())])
    } else {
        apply_span_replacements(
            source,
            vec![(node.expr_span.end..node.expr_span.end, format!(".visible({trimmed})"))],
        )
    }
}

/// Losslessly update or append `.enabled(expr)` on a widget.
pub fn update_widget_enabled(source: &str, node: &UiWidgetNode, new_expr: &str) -> String {
    let trimmed = new_expr.trim();
    if trimmed.is_empty() {
        if let Some(e) = &node.enabled {
            return apply_span_replacements(source, vec![(e.call_span.clone(), String::new())]);
        }
        return source.to_string();
    }
    if let Some(e) = &node.enabled {
        apply_span_replacements(source, vec![(e.arg_span.clone(), trimmed.to_string())])
    } else {
        apply_span_replacements(
            source,
            vec![(node.expr_span.end..node.expr_span.end, format!(".enabled({trimmed})"))],
        )
    }
}

/// Losslessly update or append `.buttonImage(expr)` on a widget.
pub fn update_widget_button_image(source: &str, node: &UiWidgetNode, new_expr: &str) -> String {
    let trimmed = new_expr.trim();
    if trimmed.is_empty() {
        if let Some(p) = &node.button_image {
            return apply_span_replacements(source, vec![(p.call_span.clone(), String::new())]);
        }
        return source.to_string();
    }
    if let Some(p) = &node.button_image {
        apply_span_replacements(source, vec![(p.arg_span.clone(), trimmed.to_string())])
    } else {
        apply_span_replacements(
            source,
            vec![(node.expr_span.end..node.expr_span.end, format!(".buttonImage({trimmed})"))],
        )
    }
}

/// Losslessly update or append `.hoveredButtonImage(expr)` on a widget.
pub fn update_widget_hovered_button_image(
    source: &str,
    node: &UiWidgetNode,
    new_expr: &str,
) -> String {
    let trimmed = new_expr.trim();
    if trimmed.is_empty() {
        if let Some(p) = &node.hovered_button_image {
            return apply_span_replacements(source, vec![(p.call_span.clone(), String::new())]);
        }
        return source.to_string();
    }
    if let Some(p) = &node.hovered_button_image {
        apply_span_replacements(source, vec![(p.arg_span.clone(), trimmed.to_string())])
    } else {
        apply_span_replacements(
            source,
            vec![(
                node.expr_span.end..node.expr_span.end,
                format!(".hoveredButtonImage({trimmed})"),
            )],
        )
    }
}

/// Losslessly update or append `.onClick { body }` on a widget.
pub fn update_widget_on_click(source: &str, node: &UiWidgetNode, new_body: &str) -> String {
    let trimmed = new_body.trim();
    if trimmed.is_empty() {
        if let Some(cs) = &node.on_click_call_span {
            return apply_span_replacements(source, vec![(cs.clone(), String::new())]);
        }
        return source.to_string();
    }
    let body = trimmed
        .strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'))
        .unwrap_or(trimmed)
        .trim();
    if let Some(span) = &node.on_click_span {
        apply_span_replacements(source, vec![(span.clone(), format!("{{ {body} }}"))])
    } else {
        apply_span_replacements(
            source,
            vec![(node.expr_span.end..node.expr_span.end, format!(".onClick {{ {body} }}"))],
        )
    }
}

/// Insert a new widget or control-flow statement cleanly at the end of a container block.
pub fn insert_widget_into_container(
    source: &str,
    container: Option<&UiWidgetNode>,
    kind: UiInsertWidgetKind,
    canvas_size: (u32, u32),
    default_texture: Option<&str>,
) -> String {
    let Some(block_span) = container.and_then(|c| c.block_span.as_ref()) else {
        return source.to_string();
    };
    let close_brace = block_span.end.saturating_sub(1);
    if close_brace > source.len() || source.as_bytes().get(close_brace) != Some(&b'}') {
        return source.to_string();
    }

    let cw = canvas_size.0.max(1) as f32;
    let ch = canvas_size.1.max(1) as f32;
    let cx = (cw * 0.25).round();
    let cy = (ch * 0.35).round();

    let line_start = source[..close_brace]
        .rfind('\n')
        .map(|i| i + 1)
        .unwrap_or(0);
    let prefix_on_close_line = &source[line_start..close_brace];
    let base_indent = if prefix_on_close_line.trim().is_empty() {
        prefix_on_close_line
    } else {
        "    "
    };
    let indent = format!("{base_indent}    ");

    let asset = default_texture.unwrap_or("ui/placeholder");
    let is_flow_parent = container.is_some_and(|c| c.kind.is_flow_container());
    let pos_suffix = if is_flow_parent {
        String::new()
    } else {
        format!(".position({cx}, {cy})")
    };

    let snippet = match kind {
        UiInsertWidgetKind::Box => {
            format!("{indent}box {{\n{indent}}}.size(420, 300){pos_suffix}\n")
        }
        UiInsertWidgetKind::Column => {
            format!("{indent}column {{\n{indent}}}.size(420, 300).gap(12){pos_suffix}\n")
        }
        UiInsertWidgetKind::Row => {
            format!("{indent}row {{\n{indent}}}.size(600, 100).gap(16){pos_suffix}\n")
        }
        UiInsertWidgetKind::Grid => {
            format!("{indent}grid(columns: 3) {{\n{indent}}}.fillWidth().gap(16){pos_suffix}\n")
        }
        UiInsertWidgetKind::Scroll => {
            format!(
                "{indent}scroll {{\n{indent}    text(\"Scroll Item\").fontSize(28).color(1, 1, 1, 1)\n{indent}}}.size(640, 420).gap(12){pos_suffix}\n"
            )
        }
        UiInsertWidgetKind::Image => {
            let img_asset = default_texture.unwrap_or("bg/placeholder");
            format!("{indent}image(\"{img_asset}\").size(480, 270){pos_suffix}\n")
        }
        UiInsertWidgetKind::Text => {
            format!(
                "{indent}text(\"New Label\").size(520, 72).fontSize(42).color(1, 1, 1, 1){pos_suffix}\n"
            )
        }
        UiInsertWidgetKind::Button => {
            format!(
                "{indent}button {{ text(\"Button\").fontSize(36).color(1, 1, 1, 1) }}.size(320, 88).surface(0.16, 0.20, 0.28, 0.92).onClick {{ () }}{pos_suffix}\n"
            )
        }
        UiInsertWidgetKind::ImageButton => {
            let btn_asset = default_texture.unwrap_or("ui/button");
            format!(
                "{indent}button {{ spacer() }}.size(260, 84).buttonImage(\"{btn_asset}\").hoveredButtonImage(\"{btn_asset}\").onClick {{ () }}{pos_suffix}\n"
            )
        }
        UiInsertWidgetKind::Slider => {
            format!(
                "{indent}slider(0.5, 0.0, 1.0).size(360, 40).onChange {{ v: Float -> () }}{pos_suffix}\n"
            )
        }
        UiInsertWidgetKind::Toggle => {
            format!(
                "{indent}toggle(false) {{ image(\"{asset}\") }}.size(120, 48).onChange {{ v: Bool -> () }}{pos_suffix}\n"
            )
        }
        UiInsertWidgetKind::Checkbox => {
            format!(
                "{indent}checkbox(false).size(36, 36).onChange {{ v: Bool -> () }}{pos_suffix}\n"
            )
        }
        UiInsertWidgetKind::Progress => {
            format!("{indent}progress(0.5).range(0.0, 1.0).size(360, 24){pos_suffix}\n")
        }
        UiInsertWidgetKind::TextInput => {
            format!(
                "{indent}textInput(\"\").placeholder(\"Enter text...\").size(420, 56).onChange {{ v: String -> () }}{pos_suffix}\n"
            )
        }
        UiInsertWidgetKind::Spacer => {
            format!("{indent}spacer(24)\n")
        }
        UiInsertWidgetKind::ChoiceOptions => {
            format!(
                "{indent}choiceOptions {{ index: Int, label: String ->\n{indent}    button(index) {{ text(label).fontSize(32).color(1, 1, 1, 1) }}.fillWidth().minSize(height: 64).paddingXY(24, 14).surface(0.14, 0.16, 0.22, 0.90)\n{indent}}}.width(.pct(80)).maxSize(width: 720).gap(16)\n"
            )
        }
        UiInsertWidgetKind::IfBlock => {
            format!(
                "{indent}if true {{\n{indent}    text(\"Conditional\").size(360, 56).fontSize(32).color(1, 1, 1, 1){pos_suffix}\n{indent}}}\n"
            )
        }
        UiInsertWidgetKind::WhileLoop => {
            format!(
                "{indent}var loopIdx = 0\n{indent}while loopIdx < 3 {{\n{indent}    text(f\"Row {{loopIdx}}\").fontSize(28).color(1, 1, 1, 1)\n{indent}    loopIdx = loopIdx + 1\n{indent}}}\n"
            )
        }
    };

    let insert_at = if prefix_on_close_line.trim().is_empty() {
        line_start
    } else {
        close_brace
    };

    let mut out = source.to_string();
    let mut to_insert = snippet;
    if insert_at == close_brace && !out[..insert_at].ends_with('\n') {
        to_insert.insert(0, '\n');
    }
    out.insert_str(insert_at, &to_insert);
    out
}

/// Delete a widget expression (and its full line when it occupies the whole line).
pub fn delete_widget_node(source: &str, node: &UiWidgetNode) -> String {
    let range = full_widget_line_range(source, node);
    let mut out = source.to_string();
    out.replace_range(range, "");
    out
}

fn full_widget_line_range(source: &str, node: &UiWidgetNode) -> Range<usize> {
    let mut start = node.expr_span.start.min(source.len());
    let mut end = node.expr_span.end.min(source.len());
    if !source.is_char_boundary(start) || !source.is_char_boundary(end) || start > end {
        return 0..0;
    }
    let line_start = source[..start].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let line_end = source[end..]
        .find('\n')
        .map(|i| end + i + 1)
        .unwrap_or(source.len());
    if source[line_start..start].trim().is_empty() && source[end..line_end].trim().is_empty() {
        start = line_start;
        end = line_end;
    }
    start..end
}

fn widget_identity_matches(a: &UiWidgetNode, b: &UiWidgetNode) -> bool {
    a.callee_name == b.callee_name
        && a.invocation_span == b.invocation_span
        && a.expr_span == b.expr_span
}

/// Reorder a widget relative to its sibling in the same container (e.g. send a background Image
/// behind Text/Buttons). Returns `(updated_source, new_node_id)` when a swap was possible,
/// tracking the moved widget's exact new AST node ID even when swapping across multi-child
/// containers like `Column` or `Row`.
pub fn move_widget_sibling(
    source: &str,
    model: &UiDocumentModel,
    node_id: usize,
    move_up: bool,
    canvas_size: (u32, u32),
) -> Option<(String, usize)> {
    move_widget_sibling_with_env(
        source,
        model,
        node_id,
        move_up,
        &UiPreviewEnvironment::from_canvas(canvas_size),
    )
}

/// Environment-aware, span-verified variant of [`move_widget_sibling`].
pub fn move_widget_sibling_with_env(
    source: &str,
    model: &UiDocumentModel,
    node_id: usize,
    move_up: bool,
    env: &UiPreviewEnvironment,
) -> Option<(String, usize)> {
    let expected_node = model.node(node_id)?;
    let parent_id = expected_node.parent_id;
    let expected_siblings: &[usize] = match parent_id {
        Some(pid) => &model.node(pid)?.children,
        None => &model.root_ids,
    };
    let pos = expected_siblings.iter().position(|&id| id == node_id)?;
    let target_pos = if move_up {
        pos.checked_sub(1)?
    } else {
        (pos + 1 < expected_siblings.len()).then_some(pos + 1)?
    };
    let expected_a = model.node(expected_siblings[pos.min(target_pos)])?;
    let expected_b = model.node(expected_siblings[pos.max(target_pos)])?;

    // Re-parse authoritative source and verify both swapped siblings' identities and spans before
    // slicing `source` (R2-P0-1).
    let fresh = parse_ui_document_entry_with_env(
        source,
        env,
        model.outline.active_entry_name.as_deref(),
    );
    if fresh.parse_error.is_some()
        || fresh.outline.active_entry_name != model.outline.active_entry_name
    {
        return None;
    }
    let fresh_siblings: &[usize] = match parent_id {
        Some(pid) => &fresh.node(pid)?.children,
        None => &fresh.root_ids,
    };
    if fresh_siblings.len() != expected_siblings.len() {
        return None;
    }
    let a = fresh.node(*fresh_siblings.get(pos.min(target_pos))?)?;
    let b = fresh.node(*fresh_siblings.get(pos.max(target_pos))?)?;
    if !widget_identity_matches(a, expected_a) || !widget_identity_matches(b, expected_b) {
        return None;
    }

    let ra = full_widget_line_range(source, a);
    let rb = full_widget_line_range(source, b);
    if ra.is_empty()
        || rb.is_empty()
        || ra.end > rb.start
        || rb.end > source.len()
        || !source.is_char_boundary(ra.start)
        || !source.is_char_boundary(ra.end)
        || !source.is_char_boundary(rb.start)
        || !source.is_char_boundary(rb.end)
    {
        return None;
    }
    let text_a = source[ra.clone()].to_string();
    let text_b = source[rb.clone()].to_string();
    let mut out = String::with_capacity(source.len());
    out.push_str(&source[..ra.start]);
    out.push_str(&text_b);
    out.push_str(&source[ra.end..rb.start]);
    out.push_str(&text_a);
    out.push_str(&source[rb.end..]);

    // Re-parse to locate the moved widget's exact new node ID at `target_pos` inside the same parent.
    let reparsed = parse_ui_document_entry_with_env(
        &out,
        env,
        model.outline.active_entry_name.as_deref(),
    );
    let new_id = match parent_id {
        Some(pid) => reparsed
            .node(pid)
            .and_then(|p| p.children.get(target_pos).copied())
            .unwrap_or(node_id),
        None => reparsed.root_ids.get(target_pos).copied().unwrap_or(node_id),
    };
    Some((out, new_id))
}

/// Reorders a flow child widget directly to `target_pos` among its container's children
/// (used by canvas drag-reorder for flow items so they are NEVER silently converted to `.position`).
pub fn reorder_widget_to_sibling_index(
    source: &str,
    model: &UiDocumentModel,
    node_id: usize,
    target_pos: usize,
    canvas_size: (u32, u32),
) -> Option<(String, usize)> {
    reorder_widget_to_sibling_index_with_env(
        source,
        model,
        node_id,
        target_pos,
        &UiPreviewEnvironment::from_canvas(canvas_size),
    )
}

/// Environment-aware, span-verified variant of [`reorder_widget_to_sibling_index`].
/// Reparses `source` and verifies both source and destination sibling identities against `model`
/// before performing any source rewrite so stale drag snapshots can NEVER corrupt current source.
pub fn reorder_widget_to_sibling_index_with_env(
    source: &str,
    model: &UiDocumentModel,
    node_id: usize,
    target_pos: usize,
    env: &UiPreviewEnvironment,
) -> Option<(String, usize)> {
    let expected_src = model.node(node_id)?;
    let expected_parent_id = expected_src.parent_id;
    let expected_siblings: &[usize] = match expected_parent_id {
        Some(pid) => &model.node(pid)?.children,
        None => &model.root_ids,
    };
    let expected_dst_idx = target_pos.min(expected_siblings.len().saturating_sub(1));
    let expected_dst = model.node(*expected_siblings.get(expected_dst_idx)?)?;

    // Verify authoritative source matches the pre-drag snapshot for both source and target
    // siblings before starting any reorder loop (R2-P0-1).
    let fresh = parse_ui_document_entry_with_env(
        source,
        env,
        model.outline.active_entry_name.as_deref(),
    );
    if fresh.parse_error.is_some()
        || fresh.outline.active_entry_name != model.outline.active_entry_name
    {
        return None;
    }
    let fresh_src = fresh.node(node_id)?;
    if !widget_identity_matches(fresh_src, expected_src)
        || fresh_src.parent_id != expected_parent_id
    {
        return None;
    }
    let fresh_siblings: &[usize] = match expected_parent_id {
        Some(pid) => &fresh.node(pid)?.children,
        None => &fresh.root_ids,
    };
    if fresh_siblings.len() != expected_siblings.len() {
        return None;
    }
    let fresh_dst = fresh.node(*fresh_siblings.get(expected_dst_idx)?)?;
    if !widget_identity_matches(fresh_dst, expected_dst) {
        return None;
    }

    let mut cur_source = source.to_owned();
    let mut cur_model = fresh;
    let mut cur_id = node_id;

    loop {
        let node = cur_model.node(cur_id)?;
        let siblings: &[usize] = match node.parent_id {
            Some(pid) => &cur_model.node(pid)?.children,
            None => &cur_model.root_ids,
        };
        let cur_pos = siblings.iter().position(|&id| id == cur_id)?;
        let clamped_target = target_pos.min(siblings.len().saturating_sub(1));
        if cur_pos == clamped_target {
            break;
        }
        let move_up = clamped_target < cur_pos;
        let (next_src, next_id) =
            move_widget_sibling_with_env(&cur_source, &cur_model, cur_id, move_up, env)?;
        cur_model = parse_ui_document_entry_with_env(
            &next_src,
            env,
            cur_model.outline.active_entry_name.as_deref(),
        );
        cur_source = next_src;
        cur_id = next_id;
    }

    (cur_source != source).then_some((cur_source, cur_id))
}

/// Generate a clean, engine-validated 0.5.0 custom UI screen starter scaled to `canvas_size`.
pub fn custom_ui_screen_starter(title: &str, canvas_size: (u32, u32)) -> String {
    let w = canvas_size.0.max(640) as f32;
    let h = canvas_size.1.max(360) as f32;
    let sx = w / 1920.0;
    let sy = h / 1080.0;
    let s = sx.min(sy);
    let p = |v: f32| (v * sx).round() as i64;
    let q = |v: f32| (v * sy).round() as i64;
    let f = |v: f32| (v * s).round().max(18.0) as i64;
    let clean_title = title.replace('"', "'");

    format!(
        "@:context(modal: Modal<Unit, Unit>)\n\
         global fn view() -> UiNode {{\n\
         \x20   box {{\n\
         \x20       column {{\n\
         \x20           text(\"{clean_title}\").fontSize({}).color(1.0, 1.0, 1.0, 1.0)\n\
         \x20           button {{ text(\"Close\").fontSize({}).color(1, 1, 1, 1) }}.size({}, {}).surface(0.16, 0.20, 0.28, 0.92).onClick {{ modal.close(()) }}\n\
         \x20       }}.width({}).padding({}).gap({}).align(.center).surface(0.08, 0.10, 0.15, 0.92).place(.center)\n\
         \x20   }}.surface(0.03, 0.04, 0.07, 0.86).onBack {{ modal.close(()) }}\n\
         }}\n",
        f(44.0),
        f(30.0),
        p(280.0),
        q(76.0),
        p(640.0),
        q(32.0),
        q(24.0),
    )
}

/// Generate a clean, engine-validated 0.5.0 `.ui.hks` starter template scaled to `canvas_size`.
pub fn ui_screen_template(template: UiScreenTemplate, canvas_size: (u32, u32)) -> String {
    let w = canvas_size.0.max(640) as f32;
    let h = canvas_size.1.max(360) as f32;
    let sx = w / 1920.0;
    let sy = h / 1080.0;
    let s = sx.min(sy);
    let p = |v: f32| (v * sx).round() as i64;
    let q = |v: f32| (v * sy).round() as i64;
    let f = |v: f32| (v * s).round().max(18.0) as i64;

    match template {
        UiScreenTemplate::Dialogue => format!(
            "global fn view() -> UiNode {{\n\
             \x20   box {{\n\
             \x20       column {{\n\
             \x20           text(dialogue.speaker).fontSize({}).color(0.95, 0.72, 0.82, 1.0).visible(dialogue.speaker != \"\")\n\
             \x20           text(dialogue.text).fillWidth().fontSize({}).color(1.0, 1.0, 1.0, 1.0)\n\
             \x20       }}.width(.pct(88)).minSize(height: {}).padding({}).gap({}).surface(0.05, 0.06, 0.09, 0.86).place(.bottomCenter).visible(dialogue.visible)\n\
             \x20   }}.paddingBottom({}).safeArea()\n\
             }}\n",
            f(40.0),
            f(34.0),
            q(240.0),
            q(32.0),
            q(14.0),
            q(36.0),
        ),
        UiScreenTemplate::Choice => format!(
            "global fn view() -> UiNode {{\n\
             \x20   box {{\n\
             \x20       column {{\n\
             \x20           text(choice.prompt).fontSize({}).color(1.0, 1.0, 1.0, 0.92).visible(choice.prompt != \"\")\n\
             \x20           choiceOptions {{ index: Int, label: String ->\n\
             \x20               button(index) {{\n\
             \x20                   text(label).fontSize({}).color(1.0, 1.0, 1.0, 1.0)\n\
             \x20               }}.fillWidth().minSize(height: {}).paddingXY({}, {}).surface(0.12, 0.14, 0.20, 0.90)\n\
             \x20           }}.fillWidth().gap({})\n\
             \x20       }}.width(.pct(80)).maxSize(width: {}).align(.center).gap({}).place(.center)\n\
             \x20   }}.surface(0.0, 0.0, 0.0, 0.52).safeArea()\n\
             }}\n",
            f(36.0),
            f(38.0),
            q(88.0),
            p(24.0),
            q(14.0),
            q(18.0),
            p(960.0),
            q(24.0),
        ),
        UiScreenTemplate::Title => format!(
            "@:context(modal: Modal<Unit, Unit>)\n\
             global fn view() -> UiNode {{\n\
             \x20   box {{\n\
             \x20       text(\"Visual Novel Title\").position({}, {}).fontSize({}).color(1.0, 1.0, 1.0, 1.0)\n\
             \x20       column {{\n\
             \x20           button {{\n\
             \x20               text(\"New Game\").fontSize({}).color(1.0, 1.0, 1.0, 1.0)\n\
             \x20           }}.size({}, {}).surface(0.16, 0.20, 0.28, 0.90).onClick {{ modal.close(()) }}\n\
             \x20           button {{\n\
             \x20               text(\"Settings\").fontSize({}).color(0.92, 0.94, 0.98, 1.0)\n\
             \x20           }}.size({}, {}).surface(0.12, 0.14, 0.20, 0.85).onClick {{ ui.openRole(roles.settings, ()) }}\n\
             \x20       }}.position({}, {}).gap({})\n\
             \x20   }}.surface(0.04, 0.05, 0.08, 0.92)\n\
             }}\n",
            p(180.0),
            q(180.0),
            f(84.0),
            f(38.0),
            p(420.0),
            q(96.0),
            f(38.0),
            p(420.0),
            q(96.0),
            p(180.0),
            q(640.0),
            q(20.0),
        ),
        UiScreenTemplate::Menu => format!(
            "@:context(modal: Modal<Unit, Unit>)\n\
             global fn view() -> UiNode {{\n\
             \x20   box {{\n\
             \x20       column {{\n\
             \x20           text(\"MENU\").fontSize({}).color(1.0, 1.0, 1.0, 1.0)\n\
             \x20           button {{ text(\"Resume\").fontSize({}).color(1, 1, 1, 1) }}.size({}, {}).surface(0.16, 0.20, 0.28, 0.92).onClick {{ modal.close(()) }}\n\
             \x20           button {{ text(\"Save\").fontSize({}).color(1, 1, 1, 1) }}.size({}, {}).surface(0.12, 0.14, 0.20, 0.90).onClick {{ ui.openRole(roles.save, ()) }}\n\
             \x20           button {{ text(\"Load\").fontSize({}).color(1, 1, 1, 1) }}.size({}, {}).surface(0.12, 0.14, 0.20, 0.90).onClick {{ ui.openRole(roles.load, ()) }}\n\
             \x20           button {{ text(\"History\").fontSize({}).color(1, 1, 1, 1) }}.size({}, {}).surface(0.12, 0.14, 0.20, 0.90).enabled(input.history).onClick {{ if input.history {{ ui.openRole(roles.history, ()) }}; () }}\n\
             \x20           button {{ text(\"Settings\").fontSize({}).color(1, 1, 1, 1) }}.size({}, {}).surface(0.12, 0.14, 0.20, 0.90).onClick {{ ui.openRole(roles.settings, ()) }}\n\
             \x20           button {{ text(\"Return to Title\").fontSize({}).color(0.96, 0.72, 0.72, 1) }}.size({}, {}).surface(0.24, 0.10, 0.12, 0.90).onClick {{ story.goto(@root.startup, .{{ reset: .session }}) }}\n\
             \x20       }}.align(.center).gap({}).place(.center)\n\
             \x20   }}.surface(0.0, 0.0, 0.0, 0.72).onBack {{ modal.close(()) }}\n\
             }}\n",
            f(48.0),
            f(32.0),
            p(420.0),
            q(80.0),
            f(32.0),
            p(420.0),
            q(80.0),
            f(32.0),
            p(420.0),
            q(80.0),
            f(32.0),
            p(420.0),
            q(80.0),
            f(32.0),
            p(420.0),
            q(80.0),
            f(32.0),
            p(420.0),
            q(80.0),
            q(18.0),
        ),
        UiScreenTemplate::Save => format!(
            "fn slotLabel(slot: String, idx: Int) -> String {{\n\
             \x20   if storage.exists(slot) {{\n\
             \x20       let d = storage.details(slot)\n\
             \x20       if d.line != \"\" {{ return f\"Slot {{idx}}: {{d.line}}\" }}\n\
             \x20       return f\"Slot {{idx}}: Saved\"\n\
             \x20   }}\n\
             \x20   f\"Slot {{idx}} — Empty\"\n\
             }}\n\n\
             @:context(modal: Modal<Unit, Unit>)\n\
             global fn view() -> UiNode {{\n\
             \x20   box {{\n\
             \x20       column {{\n\
             \x20           text(\"SAVE DATA\").fontSize({}).color(1.0, 1.0, 1.0, 1.0)\n\
             \x20           grid(columns: 2) {{\n\
             \x20               button {{ text(slotLabel(\"slot_1\", 1)).fontSize({}).color(1, 1, 1, 1) }}.fillWidth().minSize(height: {}).padding({}).surface(0.14, 0.16, 0.22, 0.92).onClick {{ storage.save(\"slot_1\") }}\n\
             \x20               button {{ text(slotLabel(\"slot_2\", 2)).fontSize({}).color(1, 1, 1, 1) }}.fillWidth().minSize(height: {}).padding({}).surface(0.14, 0.16, 0.22, 0.92).onClick {{ storage.save(\"slot_2\") }}\n\
             \x20               button {{ text(slotLabel(\"slot_3\", 3)).fontSize({}).color(1, 1, 1, 1) }}.fillWidth().minSize(height: {}).padding({}).surface(0.14, 0.16, 0.22, 0.92).onClick {{ storage.save(\"slot_3\") }}\n\
             \x20               button {{ text(slotLabel(\"slot_4\", 4)).fontSize({}).color(1, 1, 1, 1) }}.fillWidth().minSize(height: {}).padding({}).surface(0.14, 0.16, 0.22, 0.92).onClick {{ storage.save(\"slot_4\") }}\n\
             \x20           }}.fillWidth().gap({})\n\
             \x20           button {{ text(\"Back\").fontSize({}).color(0.92, 0.94, 0.98, 1) }}.size({}, {}).surface(0.18, 0.12, 0.14, 0.90).onClick {{ modal.close(()) }}\n\
             \x20       }}.width(.pct(80)).maxSize(width: {}).gap({}).place(.center)\n\
             \x20   }}.surface(0.03, 0.04, 0.07, 0.88).onBack {{ modal.close(()) }}\n\
             }}\n",
            f(48.0),
            f(30.0),
            q(110.0),
            q(16.0),
            f(30.0),
            q(110.0),
            q(16.0),
            f(30.0),
            q(110.0),
            q(16.0),
            f(30.0),
            q(110.0),
            q(16.0),
            q(18.0),
            f(30.0),
            p(320.0),
            q(76.0),
            p(1200.0),
            q(24.0),
        ),
        UiScreenTemplate::Load => format!(
            "fn slotLabel(slot: String, idx: Int) -> String {{\n\
             \x20   if storage.exists(slot) {{\n\
             \x20       let d = storage.details(slot)\n\
             \x20       if d.line != \"\" {{ return f\"Slot {{idx}}: {{d.line}}\" }}\n\
             \x20       return f\"Slot {{idx}}: Saved\"\n\
             \x20   }}\n\
             \x20   f\"Slot {{idx}} — Empty\"\n\
             }}\n\n\
             @:context(modal: Modal<Unit, Unit>)\n\
             global fn view() -> UiNode {{\n\
             \x20   box {{\n\
             \x20       column {{\n\
             \x20           text(\"LOAD DATA\").fontSize({}).color(1.0, 1.0, 1.0, 1.0)\n\
             \x20           grid(columns: 2) {{\n\
             \x20               button {{ text(slotLabel(\"slot_1\", 1)).fontSize({}).color(1, 1, 1, 1) }}.fillWidth().minSize(height: {}).padding({}).surface(0.14, 0.16, 0.22, 0.92).enabled(storage.exists(\"slot_1\")).onClick {{ storage.load(\"slot_1\") }}\n\
             \x20               button {{ text(slotLabel(\"slot_2\", 2)).fontSize({}).color(1, 1, 1, 1) }}.fillWidth().minSize(height: {}).padding({}).surface(0.14, 0.16, 0.22, 0.92).enabled(storage.exists(\"slot_2\")).onClick {{ storage.load(\"slot_2\") }}\n\
             \x20               button {{ text(slotLabel(\"slot_3\", 3)).fontSize({}).color(1, 1, 1, 1) }}.fillWidth().minSize(height: {}).padding({}).surface(0.14, 0.16, 0.22, 0.92).enabled(storage.exists(\"slot_3\")).onClick {{ storage.load(\"slot_3\") }}\n\
             \x20               button {{ text(slotLabel(\"slot_4\", 4)).fontSize({}).color(1, 1, 1, 1) }}.fillWidth().minSize(height: {}).padding({}).surface(0.14, 0.16, 0.22, 0.92).enabled(storage.exists(\"slot_4\")).onClick {{ storage.load(\"slot_4\") }}\n\
             \x20           }}.fillWidth().gap({})\n\
             \x20           button {{ text(\"Back\").fontSize({}).color(0.92, 0.94, 0.98, 1) }}.size({}, {}).surface(0.18, 0.12, 0.14, 0.90).onClick {{ modal.close(()) }}\n\
             \x20       }}.width(.pct(80)).maxSize(width: {}).gap({}).place(.center)\n\
             \x20   }}.surface(0.03, 0.04, 0.07, 0.88).onBack {{ modal.close(()) }}\n\
             }}\n",
            f(48.0),
            f(30.0),
            q(110.0),
            q(16.0),
            f(30.0),
            q(110.0),
            q(16.0),
            f(30.0),
            q(110.0),
            q(16.0),
            f(30.0),
            q(110.0),
            q(16.0),
            q(18.0),
            f(30.0),
            p(320.0),
            q(76.0),
            p(1200.0),
            q(24.0),
        ),
        UiScreenTemplate::History => format!(
            "@:context(modal: Modal<Unit, Unit>)\n\
             global fn view() -> UiNode {{\n\
             \x20   let entries = history.entries\n\
             \x20   let total = count(entries)\n\
             \x20   var start = total - 20\n\
             \x20   if start < 0 {{ start = 0 }}\n\
             \x20   column {{\n\
             \x20       text(\"BACKLOG\").fontSize({}).color(1.0, 1.0, 1.0, 1.0)\n\
             \x20       scroll {{\n\
             \x20           var i = start\n\
             \x20           while i < total {{\n\
             \x20               let e = item(entries, i)\n\
             \x20               column {{\n\
             \x20                   text(e.speaker).fontSize({}).color(0.95, 0.76, 0.86, 1.0).visible(e.speaker != \"\")\n\
             \x20                   text(e.text).fillWidth().fontSize({}).color(1.0, 1.0, 1.0, 1.0)\n\
             \x20               }}.fillWidth().padding({}).gap({}).surface(0.10, 0.12, 0.18, 0.86)\n\
             \x20               i = i + 1\n\
             \x20           }}\n\
             \x20       }}.fillWidth().weight(1.0).initialScroll(.end).gap({})\n\
             \x20       button {{ text(\"Close\").fontSize({}).color(1, 1, 1, 1) }}.size({}, {}).surface(0.18, 0.14, 0.22, 0.92).onClick {{ modal.close(()) }}\n\
             \x20   }}.padding({}).gap({}).surface(0.03, 0.04, 0.07, 0.90).safeArea().onBack {{ modal.close(()) }}\n\
             }}\n",
            f(48.0),
            f(28.0),
            f(30.0),
            q(16.0),
            q(6.0),
            q(14.0),
            f(30.0),
            p(280.0),
            q(74.0),
            q(40.0),
            q(20.0),
        ),
        UiScreenTemplate::Settings => format!(
            "@:context(modal: Modal<Unit, Unit>)\n\
             global fn view() -> UiNode {{\n\
             \x20   box {{\n\
             \x20       column {{\n\
             \x20           text(\"SETTINGS\").fontSize({}).color(1.0, 1.0, 1.0, 1.0)\n\
             \x20           row {{\n\
             \x20               text(\"BGM Volume\").width(.pct(34)).fontSize({}).color(1, 1, 1, 1)\n\
             \x20               button {{ text(\"Mute\").fontSize({}).color(1, 1, 1, 1) }}.size({}, {}).surface(0.14, 0.16, 0.22, 0.92).onClick {{ audio.setBgmVolume(0.0) }}\n\
             \x20               button {{ text(\"50%\").fontSize({}).color(1, 1, 1, 1) }}.size({}, {}).surface(0.14, 0.16, 0.22, 0.92).onClick {{ audio.setBgmVolume(0.5) }}\n\
             \x20               button {{ text(\"100%\").fontSize({}).color(1, 1, 1, 1) }}.size({}, {}).surface(0.14, 0.16, 0.22, 0.92).onClick {{ audio.setBgmVolume(1.0) }}\n\
             \x20           }}.fillWidth().align(.center).gap({})\n\
             \x20           row {{\n\
             \x20               text(\"SFX Volume\").width(.pct(34)).fontSize({}).color(1, 1, 1, 1)\n\
             \x20               button {{ text(\"Mute\").fontSize({}).color(1, 1, 1, 1) }}.size({}, {}).surface(0.14, 0.16, 0.22, 0.92).onClick {{ audio.setSfxVolume(0.0) }}\n\
             \x20               button {{ text(\"50%\").fontSize({}).color(1, 1, 1, 1) }}.size({}, {}).surface(0.14, 0.16, 0.22, 0.92).onClick {{ audio.setSfxVolume(0.5) }}\n\
             \x20               button {{ text(\"100%\").fontSize({}).color(1, 1, 1, 1) }}.size({}, {}).surface(0.14, 0.16, 0.22, 0.92).onClick {{ audio.setSfxVolume(1.0) }}\n\
             \x20           }}.fillWidth().align(.center).gap({})\n\
             \x20           button {{ text(\"Close\").fontSize({}).color(1, 1, 1, 1) }}.size({}, {}).surface(0.18, 0.14, 0.22, 0.92).onClick {{ modal.close(()) }}\n\
             \x20       }}.width(.pct(72)).maxSize(width: {}).gap({}).place(.center)\n\
             \x20   }}.surface(0.03, 0.04, 0.07, 0.90).onBack {{ modal.close(()) }}\n\
             }}\n",
            f(48.0),
            f(32.0),
            f(28.0),
            p(180.0),
            q(76.0),
            f(28.0),
            p(180.0),
            q(76.0),
            f(28.0),
            p(180.0),
            q(76.0),
            p(16.0),
            f(32.0),
            f(28.0),
            p(180.0),
            q(76.0),
            f(28.0),
            p(180.0),
            q(76.0),
            f(28.0),
            p(180.0),
            q(76.0),
            p(16.0),
            f(30.0),
            p(280.0),
            q(76.0),
            p(1000.0),
            q(28.0),
        ),
        UiScreenTemplate::Overlay => format!(
            "global fn view() -> UiNode {{\n\
             \x20   box {{\n\
             \x20       text(\"HUD Overlay\").position({}, {}).fontSize({}).color(1.0, 1.0, 1.0, 1.0)\n\
             \x20   }}\n\
             }}\n",
            p(64.0),
            q(48.0),
            f(36.0),
        ),
    }
}

// ---------------------------------------------------------------------------
// AST-Backed `ScriptDomain::Ui` Semantic Callback Actions (`.onClick`, `.onChange`)
// ---------------------------------------------------------------------------

use super::authoring::{AuthoringIndex, ExecutionContract};
use super::command_list::semantic::{
    AssignmentCommand, HandleTypes, Operation, SemanticContext, SemanticStatement, ValueExpr,
    analyze_statement, call_path, parse_value,
};

/// Semantic action inside a UI callback body (`button.onClick { ... }`, `onShortcut`, etc.),
/// parsed through the real HKS AST in [`hiraku_engine::authoring::ScriptDomain::Ui`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UiCallbackAction {
    /// Empty or `()` no-op body.
    None,
    /// Modal dismissal callback (`close()` or `close(result)`).
    CloseModal { result: Option<ValueExpr> },
    /// Reactive state mutation (`activeTab = 1`, `volume = v`).
    Assign(AssignmentCommand),
    /// Single `ScriptDomain::Ui` engine operation or project helper call
    /// (`storage.save("slot_1")`, `storage.saveTitled("slot_1", "Title")`,
    /// `profile.write("prefs/ask_exit", false)`, `ui.open(@ui.confirm.view)`, `sfx("click")`, etc.).
    Invoke {
        operation: Operation,
        execution: ExecutionContract,
        /// Preserves or emits `; ()` when a value-returning call is coerced to `Unit`.
        coerce_unit: bool,
    },
    /// Multi-statement or control-flow callback body preserved verbatim.
    MultiOrCustom { code: String },
}

fn unwrap_callback_braces(raw: &str) -> &str {
    let t = raw.trim();
    if let Some(inner) = t.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
        // Only strip outer braces when they wrap the entire callback block (not `.{ ... }`).
        let mut depth = 0i32;
        let mut in_str = false;
        let mut esc = false;
        let mut wraps = true;
        for (i, &b) in t.as_bytes().iter().enumerate() {
            if in_str {
                if esc {
                    esc = false;
                } else if b == b'\\' {
                    esc = true;
                } else if b == b'"' {
                    in_str = false;
                }
                continue;
            }
            match b {
                b'"' => in_str = true,
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 && i + 1 < t.len() {
                        wraps = false;
                        break;
                    }
                }
                _ => {}
            }
        }
        if wraps && depth == 0 {
            return inner.trim();
        }
    }
    t
}

/// Parses a UI callback body in `ScriptDomain::Ui` without any fragile `strip_prefix` / `find('=')`
/// string splitting.
pub fn parse_ui_callback_action(raw: &str) -> UiCallbackAction {
    parse_ui_callback_action_with_index(raw, "ui/view.hks", None)
}

/// Like [`parse_ui_callback_action`], resolving user-defined project helpers via `AuthoringIndex`.
pub fn parse_ui_callback_action_with_index(
    raw: &str,
    active_script: &str,
    index: Option<&AuthoringIndex>,
) -> UiCallbackAction {
    let body_text = unwrap_callback_braces(raw);
    if body_text.is_empty() || body_text == "()" {
        return UiCallbackAction::None;
    }
    let wrapper = format!("fn __ui_cb() {{\n{body_text}\n}}\n");
    let Ok(program) = hiraku_script::parse_program(&wrapper) else {
        return UiCallbackAction::MultiOrCustom {
            code: body_text.to_string(),
        };
    };
    let Some(Stmt::Function { body, .. }) = program.statements.first() else {
        return UiCallbackAction::MultiOrCustom {
            code: body_text.to_string(),
        };
    };
    let ctx = SemanticContext::ui(active_script, index);
    let (single_stmt, coerce_unit) = match body.statements.as_slice() {
        [] => return UiCallbackAction::None,
        [Stmt::Expr(Expr { kind: ExprKind::Unit, .. })] => return UiCallbackAction::None,
        [stmt] => (stmt, false),
        [
            stmt,
            Stmt::Expr(Expr {
                kind: ExprKind::Unit,
                ..
            }),
        ] => (stmt, true),
        _ => {
            return UiCallbackAction::MultiOrCustom {
                code: body_text.to_string(),
            };
        }
    };

    if let Stmt::Expr(Expr {
        kind:
            ExprKind::Call {
                callee,
                type_arguments,
                arguments,
                trailing_block: None,
            },
        ..
    }) = single_stmt
        && type_arguments.is_empty()
        && call_path(callee).as_deref().is_some_and(|p| {
            matches!(p, "close" | "ui.close") || p.ends_with(".close")
        })
        && arguments.len() <= 1
        && arguments.iter().all(|a| a.label.is_none())
    {
        let result = arguments.first().and_then(|a| {
            if matches!(a.value.kind, ExprKind::Unit) {
                None
            } else {
                Some(parse_value(&wrapper, &a.value, Some(&ctx)))
            }
        });
        return UiCallbackAction::CloseModal { result };
    }

    match analyze_statement(&ctx, &wrapper, single_stmt, &HandleTypes::new()) {
        Some(SemanticStatement::Assign(mut assign)) => {
            assign.spans = None;
            UiCallbackAction::Assign(assign)
        }
        Some(SemanticStatement::Invoke(inv)) if inv.binding.is_none() => UiCallbackAction::Invoke {
            operation: inv.operation,
            execution: inv.execution,
            coerce_unit,
        },
        _ => UiCallbackAction::MultiOrCustom {
            code: body_text.to_string(),
        },
    }
}

/// Renders a [`UiCallbackAction`] back into inner callback HKS source (`storage.save("slot_1")`,
/// `modal.close(true)`, `activeTab = 2`, etc.).
pub fn render_ui_callback_action(action: &UiCallbackAction) -> String {
    render_ui_callback_action_for_modal(action, None)
}

/// Like [`render_ui_callback_action`], using the active entry's actual modal parameter name
/// (e.g. `modal`, `close`, `m`) when rendering [`UiCallbackAction::CloseModal`].
pub fn render_ui_callback_action_for_modal(
    action: &UiCallbackAction,
    modal_param: Option<&str>,
) -> String {
    let mp = modal_param
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("modal");
    match action {
        UiCallbackAction::None => "()".into(),
        UiCallbackAction::CloseModal { result: None } => format!("{mp}.close(())"),
        UiCallbackAction::CloseModal { result: Some(val) } => {
            format!("{mp}.close({})", val.to_hks())
        }
        UiCallbackAction::Assign(assign) => assign.to_hks(),
        UiCallbackAction::Invoke {
            operation,
            coerce_unit,
            ..
        } => {
            let call = operation.to_hks();
            if *coerce_unit {
                format!("{call}; ()")
            } else {
                call
            }
        }
        UiCallbackAction::MultiOrCustom { code } => code.trim().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_v05_ui_scripts_and_applies_lossless_hks_edits() {
        let src = ui_screen_template(UiScreenTemplate::Title, (1920, 1080));
        let diags = hiraku_engine::authoring::check_ui_source("ui/title.hks", &src);
        assert!(diags.is_empty(), "title template must compile cleanly: {diags:?}");

        let model = parse_ui_document(&src, (1920, 1080));
        assert!(model.parse_error.is_none());
        assert!(
            model.nodes.len() >= 4,
            "expected box + text + column + buttons, got {}",
            model.nodes.len()
        );
        assert_eq!(model.nodes[0].kind, UiWidgetKind::Box);
        assert_eq!(model.nodes[0].resolved_rect, [0.0, 0.0, 1920.0, 1080.0]);

        // RFC Release Gate #18: moving an absolutely-positioned widget edits ONLY `.position`
        // via HksSourceBackend and NEVER inserts or modifies any sizing modifier!
        let title_txt = model
            .nodes
            .iter()
            .find(|n| n.kind == UiWidgetKind::Text && n.effective_owners.position.is_some())
            .expect("positioned title text widget");
        let moved = apply_canvas_move_via_hks(
            &src,
            "ui/title.hks",
            title_txt.id,
            (1920, 1080),
            240.0,
            120.0,
        )
        .expect("canvas move via HksSourceBackend");
        assert!(moved.contains(".position(240, 120)"), "got:\n{moved}");
        assert!(
            !moved.contains("text(\"Visual Novel Title\").position(240, 120).size("),
            "move must never insert a size modifier: {moved}"
        );
        let diags2 = hiraku_engine::authoring::check_ui_source("ui/title.hks", &moved);
        assert!(diags2.is_empty(), "moved UI must compile cleanly: {diags2:?}");

        // Test widget insertion into root Box & flow sibling reordering
        let model2 = parse_ui_document(&moved, (1920, 1080));
        let root = model2.node(model2.root_container_id().unwrap());
        let with_btn = insert_widget_into_container(
            &moved,
            root,
            UiInsertWidgetKind::Button,
            (1920, 1080),
            None,
        );
        let diags3 = hiraku_engine::authoring::check_ui_source("ui/title.hks", &with_btn);
        assert!(diags3.is_empty(), "inserted button must compile cleanly: {diags3:?}");

        let with_bg = insert_widget_into_container(
            &moved,
            root,
            UiInsertWidgetKind::Image,
            (1920, 1080),
            Some("title/background"),
        );
        let m1 = parse_ui_document(&with_bg, (1920, 1080));
        let img_id1 = m1
            .nodes
            .iter()
            .find(|n| n.kind == UiWidgetKind::Image)
            .unwrap()
            .id;
        let (swapped1, img_id2) =
            move_widget_sibling(&with_bg, &m1, img_id1, true, (1920, 1080)).unwrap();
        let m2 = parse_ui_document(&swapped1, (1920, 1080));
        assert_eq!(m2.node(img_id2).unwrap().kind, UiWidgetKind::Image);
        let (swapped2, img_id3) =
            move_widget_sibling(&swapped1, &m2, img_id2, true, (1920, 1080)).unwrap();
        let m3 = parse_ui_document(&swapped2, (1920, 1080));
        assert_eq!(m3.node(img_id3).unwrap().kind, UiWidgetKind::Image);
        assert_eq!(
            m3.nodes[0].children[0], img_id3,
            "Image should now be first child of root Box"
        );

        // Validate all standalone 0.5.0 VN UI screen templates compile cleanly with engine
        for tmpl in [
            UiScreenTemplate::Dialogue,
            UiScreenTemplate::Choice,
            UiScreenTemplate::Title,
            UiScreenTemplate::Save,
            UiScreenTemplate::Load,
            UiScreenTemplate::History,
            UiScreenTemplate::Settings,
            UiScreenTemplate::Overlay,
        ] {
            let s = ui_screen_template(tmpl, (1920, 1080));
            let d = hiraku_engine::authoring::check_ui_source(tmpl.default_path(), &s);
            assert!(d.is_empty(), "{tmpl:?} template failed validation: {d:?}\n{s}");
        }
        // Validate Menu template alongside `startup.hks` (for `@root.startup`).
        let menu_src = ui_screen_template(UiScreenTemplate::Menu, (1920, 1080));
        let menu_diags = hiraku_engine::authoring::check_ui_entry_source(
            "ui/menu.hks",
            &[
                hiraku_script::ScriptSource {
                    path: "startup.hks".into(),
                    namespace: None,
                    source: "\"Start\"".into(),
                },
                hiraku_script::ScriptSource {
                    path: "ui/menu.hks".into(),
                    namespace: None,
                    source: menu_src.clone(),
                },
            ],
        );
        assert!(
            menu_diags.is_empty(),
            "Menu template failed validation: {menu_diags:?}\n{menu_src}"
        );
    }

    #[test]
    fn authoritative_taffy_preview_solves_box_grid_weights_anchor_and_effective_owner_resize() {
        // 1. Box 1x1 Grid envelope + anchor + row sibling weight normalization (0.2 / 0.3 -> 40% / 60%)
        let layout_src = r#"global fn view() -> UiNode {
    box {
        row {
            text("Left").weight(0.2)
            text("Right").weight(0.3)
        }.width(1000).height(100).place(.topLeft)

        box {
            image("ui/card").size(200, 120)
            text("BADGE").place(.topRight)
        }.position(500, 300, anchor: .center)

        grid(columns: 2) {
            box {}.height(80)
            box {}.height(80)
        }.width(600).gap(20).position(100, 500)
    }
}
"#;
        let diags = hiraku_engine::authoring::check_ui_source("ui/layout_check.hks", layout_src);
        assert!(diags.is_empty(), "layout check script must compile: {diags:?}");
        let model = parse_ui_document(layout_src, (1920, 1080));
        assert!(model.parse_error.is_none());

        let left = model
            .nodes
            .iter()
            .find(|n| n.content_literal.as_deref() == Some("Left"))
            .unwrap();
        let right = model
            .nodes
            .iter()
            .find(|n| n.content_literal.as_deref() == Some("Right"))
            .unwrap();
        assert!(
            (left.resolved_rect[2] - 400.0).abs() < 2.0
                && (right.resolved_rect[2] - 600.0).abs() < 2.0,
            "normalized weights 0.2/0.3 inside 1000px row must yield 400/600, got {:?} / {:?}",
            left.resolved_rect,
            right.resolved_rect
        );

        // Centered anchored box (200x120 envelope at position (500, 300, anchor: .center)) -> rect at (400, 240)
        let card_box = model
            .nodes
            .iter()
            .find(|n| n.kind == UiWidgetKind::Box && n.effective_owners.position.is_some())
            .unwrap();
        assert!(
            (card_box.resolved_rect[0] - 400.0).abs() < 2.0
                && (card_box.resolved_rect[1] - 240.0).abs() < 2.0
                && (card_box.resolved_rect[2] - 200.0).abs() < 2.0
                && (card_box.resolved_rect[3] - 120.0).abs() < 2.0,
            "box envelope + center anchor must resolve to [400, 240, 200, 120], got {:?}",
            card_box.resolved_rect
        );

        // 2-column grid of width 600 with gap 20 -> each cell width = (600 - 20) / 2 = 290
        let grid_node = model
            .nodes
            .iter()
            .find(|n| n.kind == UiWidgetKind::Grid)
            .unwrap();
        let cell0 = model.node(grid_node.children[0]).unwrap();
        let cell1 = model.node(grid_node.children[1]).unwrap();
        assert!(
            (cell0.resolved_rect[2] - 290.0).abs() < 2.0
                && (cell1.resolved_rect[2] - 290.0).abs() < 2.0,
            "grid(columns: 2) width 600 gap 20 must yield 290px cells, got {:?} / {:?}",
            cell0.resolved_rect,
            cell1.resolved_rect
        );

        // 2. RFC Release Gate #19: mixed-unit `.size(.pct(80), 360).width(.vw(30))` resize
        // updates ONLY `.width` in `vw` and `.size`'s `height` in `px`, keeping `.pct(80)` intact!
        let mixed_src = r#"global fn view() -> UiNode {
    box {
        box {}.size(.pct(80), 360).width(.vw(30))
    }
}
"#;
        let mixed_model = parse_ui_document(mixed_src, (1920, 1080));
        let inner_box = mixed_model
            .nodes
            .iter()
            .find(|n| !n.is_root_widget())
            .unwrap();
        assert_eq!(
            inner_box.effective_owners.width.as_ref().unwrap().kind,
            SizeAxisOwnerKind::SingleModifier
        );
        assert_eq!(
            inner_box.effective_owners.width.as_ref().unwrap().unit,
            DimensionUnit::Vw
        );
        assert_eq!(
            inner_box.effective_owners.height.as_ref().unwrap().kind,
            SizeAxisOwnerKind::SizeModifierParam
        );
        assert_eq!(
            inner_box.effective_owners.height.as_ref().unwrap().unit,
            DimensionUnit::Px
        );
        // Resize to 960px (50vw of 1920) x 480px
        let resized = apply_canvas_resize_via_hks(
            mixed_src,
            "ui/mixed.hks",
            inner_box.id,
            (1920, 1080),
            960.0,
            480.0,
        )
        .expect("mixed-unit effective owner resize");
        assert!(
            resized.contains(".size(.pct(80), 480).width(.vw(50))"),
            "expected `.size(.pct(80), 480).width(.vw(50))`, got:\n{resized}"
        );
        let diags_mixed = hiraku_engine::authoring::check_ui_source("ui/mixed.hks", &resized);
        assert!(diags_mixed.is_empty(), "resized mixed-unit UI must compile: {diags_mixed:?}");
    }

    #[test]
    fn choice_options_exposes_lambda_button_and_flow_drag_never_injects_position() {
        let src = r#"global fn view() -> UiNode {
    box {
        choiceOptions { index: Int, label: String ->
            button(index) { text(label).fontSize(30) }
                .size(720, 72)
        }.gap(18)
    }
}
"#;
        let model = parse_ui_document(src, (1920, 1080));
        assert!(model.parse_error.is_none());
        let co = model
            .nodes
            .iter()
            .find(|n| n.kind == UiWidgetKind::ChoiceOptions)
            .expect("ChoiceOptions node");
        assert_eq!(co.children.len(), 1);
        let btn = model.node(co.children[0]).unwrap();
        assert_eq!(btn.kind, UiWidgetKind::Button);
        assert!(btn.is_flow_child(&model));

        // Moving a flow child via `apply_canvas_move_via_hks` is a strict no-op (never injects `.position`).
        let no_pos = apply_canvas_move_via_hks(src, "ui/choice.hks", btn.id, (1920, 1080), 200.0, 300.0)
            .expect("flow move guard");
        assert_eq!(no_pos, src);

        // Resizing a flow child via `apply_canvas_resize_via_hks` edits `.size` without injecting `.position`.
        let resized = apply_canvas_resize_via_hks(src, "ui/choice.hks", btn.id, (1920, 1080), 1156.0, 134.0)
            .expect("resize choice button");
        assert!(resized.contains(".size(1156, 134)"), "got:\n{resized}");
        assert!(
            !resized.contains(".position("),
            "resizing a flow child must not inject `.position(...)`: {resized}"
        );

        let updated = update_widget_button_image(src, btn, "\"ui/select/normal\"");
        assert!(updated.contains(".buttonImage(\"ui/select/normal\")"));
        let model2 = parse_ui_document(&updated, (1920, 1080));
        let btn2 = model2
            .nodes
            .iter()
            .find(|n| n.kind == UiWidgetKind::Button)
            .unwrap();
        assert_eq!(
            btn2.button_image.as_ref().and_then(|p| p.literal.as_deref()),
            Some("ui/select/normal")
        );
    }

    #[test]
    fn lossless_modifiers_multi_state_button_and_shortcuts_compile_cleanly() {
        let base = custom_ui_screen_starter("Confirm", (1920, 1080));
        let diags0 = hiraku_engine::authoring::check_ui_source("ui/confirm.hks", &base);
        assert!(diags0.is_empty(), "starter must compile: {diags0:?}");

        let m0 = parse_ui_document(&base, (1920, 1080));
        let btn = m0
            .nodes
            .iter()
            .find(|n| n.kind == UiWidgetKind::Button)
            .expect("button");

        let s1 = upsert_widget_modifier(
            &base,
            btn,
            "hovered",
            "{ text(\"Close!\").fontSize(32).color(1, 0.95, 0.6, 1) }",
        );
        let m1 = parse_ui_document(&s1, (1920, 1080));
        let btn1 = m1.nodes.iter().find(|n| n.kind == UiWidgetKind::Button).unwrap();
        let s2 = upsert_widget_modifier(
            &s1,
            btn1,
            "pressed",
            "{ text(\"Closing\").fontSize(30).color(0.8, 0.85, 1, 1) }",
        );
        let m2 = parse_ui_document(&s2, (1920, 1080));
        let btn2 = m2.nodes.iter().find(|n| n.kind == UiWidgetKind::Button).unwrap();
        let s3 = upsert_widget_modifier(&s2, btn2, "enabled", "true");
        let m3 = parse_ui_document(&s3, (1920, 1080));
        let btn3 = m3.nodes.iter().find(|n| n.kind == UiWidgetKind::Button).unwrap();
        let s4 = upsert_widget_modifier(&s3, btn3, "onHoverChange", "{ h: Bool -> () }");
        let m4 = parse_ui_document(&s4, (1920, 1080));
        let root4 = m4.nodes.iter().find(|n| n.is_root_widget()).unwrap();
        let s5 = upsert_widget_modifier(&s4, root4, "onShortcut", "(\"Escape\") { modal.close(()) }");
        let m5 = parse_ui_document(&s5, (1920, 1080));
        let root5 = m5.nodes.iter().find(|n| n.is_root_widget()).unwrap();
        let s6 = upsert_widget_modifier(&s5, root5, "pauseScene", "true");

        let diags = hiraku_engine::authoring::check_ui_source("ui/confirm.hks", &s6);
        assert!(diags.is_empty(), "multi-state button & shortcuts must compile: {diags:?}\n{s6}");

        let m6 = parse_ui_document(&s6, (1920, 1080));
        let btn6 = m6.nodes.iter().find(|n| n.kind == UiWidgetKind::Button).unwrap();
        assert!(btn6.modifiers.iter().any(|m| m.method == "hovered"));
        assert!(btn6.modifiers.iter().any(|m| m.method == "pressed"));
        assert!(btn6.modifiers.iter().any(|m| m.method == "onHoverChange"));
        let s7 = remove_widget_modifier(&s6, btn6, "onHoverChange");
        assert!(!s7.contains(".onHoverChange"));
        let diags7 = hiraku_engine::authoring::check_ui_source("ui/confirm.hks", &s7);
        assert!(diags7.is_empty(), "after removing modifier must compile: {diags7:?}");
    }

    #[test]
    fn compile_default_ui_modifiers() {
        let mut errors = Vec::new();
        for spec in ui_modifier_catalog() {
            if spec.method == "allowOverlay" {
                // `allowOverlay` takes a `@module.fn` reference to another UI component module.
                continue;
            }
            let call = format_modifier_call(spec.method, spec.default_syntax);
            let source = if spec.category == UiModifierCategory::Screen {
                format!("global fn view() -> UiNode {{ box {{ spacer() }}{call} }}")
            } else {
                format!("global fn view() -> UiNode {{ box {{ spacer(){call} }} }}")
            };
            let diags = hiraku_engine::authoring::check_ui_source("ui/modified.hks", &source);
            if !diags.is_empty() {
                errors.push(format!("{call}: {}", diags[0].message));
            }
        }
        assert!(errors.is_empty(), "{}", errors.join("\n"));
    }

    #[test]
    fn conditional_widget_returns_and_conditional_labels_have_distinct_edit_spans() {
        let source = r#"global fn view(enabled: Bool) -> UiNode {
    return if enabled {
        box {
            let title = if enabled { "Ready" } else { "Waiting" }
            text(title)
        }
    } else {
        box { text("Disabled") }
    }
}"#;
        let model = parse_ui_document(source, (1920, 1080));
        assert!(model.parse_error.is_none(), "{:?}", model.parse_error);
        let branches: Vec<_> = model.nodes.iter()
            .filter(|n| n.kind == UiWidgetKind::IfBranch).collect();
        assert_eq!(branches.len(), 1);
        assert_eq!(model.nodes.iter().filter(|n| n.kind == UiWidgetKind::Text).count(), 2);
        let edited = update_widget_content(source, branches[0], "!enabled");
        assert_eq!(edited, source.replacen("if enabled", "if !enabled", 1));
        hiraku_script::parse_program(&edited).unwrap();
    }

    #[test]
    fn recognizes_all_widgets_control_flow_and_insert_kinds() {
        let base = r#"@:context(modal: Modal<Unit, Unit>)
global fn view() -> UiNode {
    box {
        text("Base").position(40, 40).size(300, 56).fontSize(32).color(1, 1, 1, 1)
    }.onBack { modal.close(()) }
}
"#;
        let all_kinds = [
            UiInsertWidgetKind::Box,
            UiInsertWidgetKind::Column,
            UiInsertWidgetKind::Row,
            UiInsertWidgetKind::Grid,
            UiInsertWidgetKind::Scroll,
            UiInsertWidgetKind::Image,
            UiInsertWidgetKind::Text,
            UiInsertWidgetKind::Button,
            UiInsertWidgetKind::ImageButton,
            UiInsertWidgetKind::Slider,
            UiInsertWidgetKind::Toggle,
            UiInsertWidgetKind::Checkbox,
            UiInsertWidgetKind::Progress,
            UiInsertWidgetKind::TextInput,
            UiInsertWidgetKind::Spacer,
            UiInsertWidgetKind::ChoiceOptions,
            UiInsertWidgetKind::IfBlock,
            UiInsertWidgetKind::WhileLoop,
        ];

        for kind in all_kinds {
            let m = parse_ui_document(base, (1920, 1080));
            let root = m.node(m.root_container_id().unwrap());
            let inserted = insert_widget_into_container(base, root, kind, (1920, 1080), Some("ui/icon"));
            let diags = hiraku_engine::authoring::check_ui_source("ui/test_insert.hks", &inserted);
            assert!(
                diags.is_empty(),
                "inserted widget {kind:?} must compile cleanly: {diags:?}\n{inserted}"
            );
            let parsed = parse_ui_document(&inserted, (1920, 1080));
            assert!(parsed.parse_error.is_none());
            assert!(
                parsed.nodes.len() > m.nodes.len(),
                "inserted widget {kind:?} should appear in parsed tree"
            );
        }

        // Verify IfBranch, ElseBranch, LoopBlock, Scroll, Grid, Slider, Progress, Checkbox, Spacer
        let complex = r#"@:context(modal: Modal<Unit, Unit>)
global fn view() -> UiNode {
    var showExtra = true
    box {
        scroll {
            if showExtra {
                slider(0.5, 0.0, 1.0).size(320, 36).skin("ui/track", "ui/fill", "ui/thumb").onChange { v: Float -> () }
            } else {
                progress(0.4).range(0.0, 1.0).size(320, 20)
            }
            var idx = 0
            while idx < 2 {
                row {
                    checkbox(false).size(32, 32).onChange { b: Bool -> () }
                    spacer(12)
                    text(f"Entry {idx}").fontSize(26).color(1, 1, 1, 1)
                }.align(.center).gap(8)
                idx = idx + 1
            }
        }.position(100, 100).size(800, 600).padding(16).gap(12).scrollSpeed(40.0).initialScroll(.end)
    }.onBack { modal.close(()) }
}
"#;
        let diags = hiraku_engine::authoring::check_ui_source("ui/complex.hks", complex);
        assert!(diags.is_empty(), "complex widget tree must compile: {diags:?}");
        let model = parse_ui_document(complex, (1920, 1080));
        assert!(model.parse_error.is_none());
        assert!(model.nodes.iter().any(|n| n.kind == UiWidgetKind::Scroll));
        assert!(model.nodes.iter().any(|n| n.kind == UiWidgetKind::IfBranch));
        assert!(model.nodes.iter().any(|n| n.kind == UiWidgetKind::ElseBranch));
        assert!(model.nodes.iter().any(|n| n.kind == UiWidgetKind::LoopBlock));
        assert!(model.nodes.iter().any(|n| n.kind == UiWidgetKind::Slider));
        assert!(model.nodes.iter().any(|n| n.kind == UiWidgetKind::Progress));
        assert!(model.nodes.iter().any(|n| n.kind == UiWidgetKind::Checkbox));
        assert!(model.nodes.iter().any(|n| n.kind == UiWidgetKind::Spacer));

        let if_node = model
            .nodes
            .iter()
            .find(|n| n.kind == UiWidgetKind::IfBranch)
            .unwrap();
        let edited_if = update_widget_content(complex, if_node, "!showExtra");
        assert!(edited_if.contains("if !showExtra {"));
        let diags_if = hiraku_engine::authoring::check_ui_source("ui/complex.hks", &edited_if);
        assert!(diags_if.is_empty(), "edited if condition must compile: {diags_if:?}");
    }

    #[test]
    fn module_outline_and_lossless_header_state_helper_edits_compile_cleanly() {
        let base = r#"global fn view() -> UiNode {
    box {
        text("Screen A").position(40, 40).size(320, 56).fontSize(32).color(1, 1, 1, 1)
    }
}

@:context(modal: Modal<Unit, Bool>)
global fn secondary() -> UiNode {
    box {
        button { text("Confirm").fontSize(30).color(1, 1, 1, 1) }.position(80, 120).size(240, 64).onClick { modal.close(true) }
    }
}
"#;
        let m0 = parse_ui_document(base, (1920, 1080));
        assert_eq!(m0.outline.entries.len(), 2);
        assert_eq!(m0.outline.active_entry_name.as_deref(), Some("view"));

        // Switch active entry to secondary
        let m_sec = parse_ui_document_entry(base, (1920, 1080), Some("secondary"));
        assert_eq!(m_sec.outline.active_entry_name.as_deref(), Some("secondary"));
        assert!(m_sec.nodes.iter().any(|n| n.kind == UiWidgetKind::Button));
        assert_eq!(
            m_sec.outline.active_entry().unwrap().close_return_type.as_deref(),
            Some("Bool")
        );

        // Add typed screen parameter, set `@:context(modal: Modal<Unit, String>)`, add global var & helper fn
        let entry0 = m0.outline.active_entry().unwrap();
        let s1 = set_entry_close_callback(base, entry0, Some("String"));
        let m1 = parse_ui_document(&s1, (1920, 1080));
        let entry1 = m1.outline.active_entry().unwrap();
        assert_eq!(entry1.close_return_type.as_deref(), Some("String"));

        let s2 = upsert_entry_param(&s1, entry1, "page", "Int");
        let m2 = parse_ui_document(&s2, (1920, 1080));
        assert!(m2.outline.active_entry().unwrap().params.is_empty());
        assert_eq!(m2.outline.active_entry().unwrap().context_params.len(), 1);
        assert!(
            s2.contains("@:context(modal: Modal<.{ page: Int }, String>)\nglobal fn view() -> UiNode"),
            "modal params must stay `@:context(modal: Modal<P, R>) global fn view() -> UiNode`, got:\n{s2}"
        );

        let s3 = add_module_state_var(&s2, &m2.outline, true, true, "activeTab", Some("Int"), "0");
        let m3 = parse_ui_document(&s3, (1920, 1080));
        assert_eq!(m3.outline.state_vars.len(), 1);
        assert_eq!(m3.outline.state_vars[0].name, "activeTab");

        let s4 = add_helper_function(
            &s3,
            &m3.outline,
            false,
            "formatPage",
            "n: Int",
            "String",
            "f\"Page {n}\"",
        );
        let m4 = parse_ui_document(&s4, (1920, 1080));
        assert_eq!(m4.outline.helpers.len(), 1);
        assert_eq!(m4.outline.helpers[0].name, "formatPage");
        let root4 = m4
            .nodes
            .iter()
            .find(|n| n.is_root_widget())
            .unwrap();
        let s5 = upsert_widget_modifier(&s4, root4, "onBack", "{ modal.close(\"cancel\") }");

        let diags = hiraku_engine::authoring::check_ui_source("ui/multi_entry.hks", &s5);
        assert!(
            diags.is_empty(),
            "edited outline with typed params, global var, and helper fn must compile: {diags:?}\n{s5}"
        );
    }

    #[test]
    fn ui_callback_action_ast_parser_handles_ui_storage_profile_commas_and_equals_safely() {
        use crate::model::command_list::semantic::{
            LiteralValue, Operation, ProfileCommand, SaveSlotCommand, TypeSelection,
        };

        // 1. UI-domain `storage.saveTitled` with `=` and `,` inside string literal (broke string-split parser!)
        let raw_titled = r#"storage.saveTitled("slot_1", "Chapter 1, Scene 2 = Dawn")"#;
        let parsed_titled = parse_ui_callback_action(raw_titled);
        let UiCallbackAction::Invoke {
            operation: Operation::SaveSlot(SaveSlotCommand::SaveTitled { slot, title }),
            execution,
            coerce_unit: false,
        } = &parsed_titled
        else {
            panic!("expected SaveTitled invoke, got {parsed_titled:?}");
        };
        assert_eq!(slot.as_str_literal(), Some("slot_1"));
        assert_eq!(title.as_str_literal(), Some("Chapter 1, Scene 2 = Dawn"));
        assert!(execution.is_ui_effect(), "UI storage.saveTitled must carry UiEffect contract");
        assert_eq!(render_ui_callback_action(&parsed_titled), raw_titled);

        // 2. Persistent profile write inside UI settings toggle
        let raw_prof = r#"profile.write("prefs/ask_exit", false)"#;
        let parsed_prof = parse_ui_callback_action(raw_prof);
        assert!(matches!(
            &parsed_prof,
            UiCallbackAction::Invoke {
                operation: Operation::Profile(ProfileCommand::Write {
                    ty: TypeSelection::Inferred,
                    ..
                }),
                execution,
                ..
            } if !execution.allows_await()
        ));
        assert_eq!(render_ui_callback_action(&parsed_prof), raw_prof);

        // 3. Trailing `; ()` unit coercion & modal `close(true)` & state assignment
        let coerced = parse_ui_callback_action(r#"{ audio.playBgm("theme_main"); () }"#);
        assert!(matches!(
            coerced,
            UiCallbackAction::Invoke {
                coerce_unit: true,
                ..
            }
        ));
        assert_eq!(
            render_ui_callback_action(&coerced),
            r#"audio.playBgm("theme_main"); ()"#
        );

        let closed = parse_ui_callback_action("modal.close(true)");
        assert_eq!(
            closed,
            UiCallbackAction::CloseModal {
                result: Some(ValueExpr::Literal(LiteralValue::Bool(true))),
            }
        );
        assert_eq!(render_ui_callback_action(&closed), "modal.close(true)");
        assert_eq!(
            render_ui_callback_action_for_modal(&closed, Some("m")),
            "m.close(true)"
        );
        let closed_unit = parse_ui_callback_action("modal.close(())");
        assert_eq!(closed_unit, UiCallbackAction::CloseModal { result: None });
        assert_eq!(render_ui_callback_action(&closed_unit), "modal.close(())");

        let assign = parse_ui_callback_action("activeTab = 2");
        assert!(matches!(assign, UiCallbackAction::Assign(_)));
        assert_eq!(render_ui_callback_action(&assign), "activeTab = 2");
    }

    #[test]
    fn p0_1_multi_export_canvas_move_and_resize_only_modify_active_entry() {
        let src = r#"global fn first() -> UiNode {
    box {
        text("First Title").position(100, 100).size(300, 60).fontSize(32).color(1, 1, 1, 1)
    }
}

global fn second() -> UiNode {
    box {
        text("Second Title").position(100, 100).size(300, 60).fontSize(32).color(1, 1, 1, 1)
    }
}
"#;
        let second_model = parse_ui_document_entry(src, (1920, 1080), Some("second"));
        assert_eq!(second_model.outline.active_entry_name.as_deref(), Some("second"));
        let txt = second_model
            .nodes
            .iter()
            .find(|n| n.kind == UiWidgetKind::Text)
            .expect("text node in second");
        assert_eq!(txt.content_literal.as_deref(), Some("Second Title"));

        // Move in `second`: must leave `first` untouched!
        let moved = apply_canvas_move_via_hks_in_entry(
            src,
            "ui/multi.hks",
            Some("second"),
            txt.id,
            Some((txt.callee_name.as_str(), &txt.invocation_span)),
            (1920, 1080),
            420.0,
            260.0,
        )
        .expect("move second entry");
        assert!(
            moved.contains("text(\"First Title\").position(100, 100).size(300, 60)"),
            "first export must remain untouched:\n{moved}"
        );
        assert!(
            moved.contains("text(\"Second Title\").position(420, 260).size(300, 60)"),
            "second export must be moved:\n{moved}"
        );

        // Resize in `second`: must leave `first` untouched!
        let second_after_move = parse_ui_document_entry(&moved, (1920, 1080), Some("second"));
        let txt2 = second_after_move
            .nodes
            .iter()
            .find(|n| n.kind == UiWidgetKind::Text)
            .unwrap();
        let resized = apply_canvas_resize_via_hks_in_entry(
            &moved,
            "ui/multi.hks",
            Some("second"),
            txt2.id,
            Some((txt2.callee_name.as_str(), &txt2.invocation_span)),
            (1920, 1080),
            Some(500.0),
            Some(90.0),
        )
        .expect("resize second entry");
        assert!(
            resized.contains("text(\"First Title\").position(100, 100).size(300, 60)"),
            "first export must remain untouched after resize:\n{resized}"
        );
        assert!(
            resized.contains("text(\"Second Title\").position(420, 260).size(500, 90)"),
            "second export must be resized:\n{resized}"
        );

        // Mismatched invocation identity or nonexistent entry must fail closed!
        assert!(
            apply_canvas_move_via_hks_in_entry(
                src,
                "ui/multi.hks",
                Some("missing_entry"),
                txt.id,
                None,
                (1920, 1080),
                200.0,
                200.0,
            )
            .is_err()
        );
        assert!(
            apply_canvas_move_via_hks_in_entry(
                src,
                "ui/multi.hks",
                Some("second"),
                txt.id,
                Some(("button", &txt.invocation_span)),
                (1920, 1080),
                200.0,
                200.0,
            )
            .is_err()
        );
    }

    #[test]
    fn p1_9_title_template_satisfies_roles_title_and_custom_string_title_handles_settings() {
        use crate::model::project::{EditorProject, ScriptDocument};

        // 1. Default generated Title template matches `roles.title` (`Modal<Unit, Unit>`) and
        //    compiles cleanly when bound in `startup.hks`.
        let mut proj = EditorProject::load_embedded_demo();
        let title_src = ui_screen_template(UiScreenTemplate::Title, (1920, 1080));
        assert!(
            title_src.contains("@:context(modal: Modal<Unit, Unit>)\nglobal fn view() -> UiNode"),
            "Title template must match roles.title `@:context(Modal<Unit, Unit>) () -> UiNode`:\n{title_src}"
        );
        proj.documents.insert(
            "ui/title.hks".into(),
            ScriptDocument::from_source_lazy("ui/title.hks".into(), title_src, true),
        );
        assert!(proj.bind_ui_screen_in_startup("ui/title.hks", "title"));
        let startup = &proj.documents["startup.hks"].source;
        assert!(startup.contains("ui.set(roles.title, @ui.title.view)"), "{startup}");
        assert!(startup.contains("ui.openRole(roles.title, ())"), "{startup}");
        let sources: Vec<hiraku_script::ScriptSource> = proj
            .documents
            .values()
            .map(|d| hiraku_script::ScriptSource {
                path: d.path.clone(),
                namespace: None,
                source: d.source.clone(),
            })
            .collect();
        let diags = hiraku_engine::authoring::check_story_sources(sources);
        assert!(diags.is_empty(), "Unit Title bound to roles.title must compile cleanly: {diags:?}\n{startup}");

        // 2. Custom `Modal<Unit, String>` title binds via direct `ui.open(...)` loop handling
        //    BOTH `"newGame"` and `"settings"` without invalid `ui.set(roles.title, ...)`.
        let mut proj2 = EditorProject::load_embedded_demo();
        let str_title = r#"@:context(modal: Modal<Unit, String>)
global fn view() -> UiNode {
    box {
        button { text("New Game") }.onClick { modal.close("newGame") }
        button { text("Settings") }.onClick { modal.close("settings") }
    }
}
"#;
        proj2.documents.insert(
            "ui/title.hks".into(),
            ScriptDocument::from_source_lazy("ui/title.hks".into(), str_title.into(), true),
        );
        assert!(proj2.bind_ui_screen_in_startup("ui/title.hks", "title"));
        let startup2 = &proj2.documents["startup.hks"].source;
        assert!(!startup2.contains("ui.set(roles.title"), "must not emit invalid roles.title binding:\n{startup2}");
        assert!(startup2.contains("ui.open(@ui.title.view, ())"), "{startup2}");
        assert!(startup2.contains("action == \"settings\""), "{startup2}");
        assert!(startup2.contains("ui.openRole(roles.settings, ())"), "{startup2}");
        let sources2: Vec<hiraku_script::ScriptSource> = proj2
            .documents
            .values()
            .map(|d| hiraku_script::ScriptSource {
                path: d.path.clone(),
                namespace: None,
                source: d.source.clone(),
            })
            .collect();
        let diags2 = hiraku_engine::authoring::check_story_sources(sources2);
        assert!(diags2.is_empty(), "String Title direct ui.open startup loop must compile cleanly: {diags2:?}\n{startup2}");
    }

    #[test]
    fn p1_10_screen_drawer_modal_signatures_stay_single_param_and_preserve_props() {
        let base = r#"@:context(modal: Modal<String, Bool>)
global fn confirm() -> UiNode {
    box {
        text(modal.props).fontSize(32).color(1, 1, 1, 1)
        button { text("Yes") }.onClick { modal.close(true) }
    }
}
"#;
        let m0 = parse_ui_document(base, (1920, 1080));
        let e0 = m0.outline.active_entry().unwrap();
        assert!(e0.params.is_empty());
        assert_eq!(e0.modal_param_name.as_deref(), Some("modal"));
        assert_eq!(e0.modal_props_type.as_deref(), Some("String"));
        assert_eq!(e0.close_return_type.as_deref(), Some("Bool"));

        // Changing result type preserves existing `P = String`!
        let s1 = set_entry_close_callback(base, e0, Some("String"));
        assert!(
            s1.contains("@:context(modal: Modal<String, String>)\nglobal fn confirm() -> UiNode"),
            "changing R must preserve P=String:\n{s1}"
        );

        // Adding props to `Modal<Unit, String>` edits `@:context(modal: Modal<.{ page: Int }, String>)`
        // with zero regular params.
        let modal_unit = "@:context(modal: Modal<Unit, String>)\nglobal fn view() -> UiNode {\n    box {}\n}\n";
        let mu = parse_ui_document(modal_unit, (1920, 1080));
        let with_page = upsert_entry_param(modal_unit, mu.outline.active_entry().unwrap(), "page", "Int");
        assert!(
            with_page.contains("@:context(modal: Modal<.{ page: Int }, String>)\nglobal fn view() -> UiNode"),
            "{with_page}"
        );
        let mp = parse_ui_document(&with_page, (1920, 1080));
        let with_two = upsert_entry_param(&with_page, mp.outline.active_entry().unwrap(), "title", "String");
        assert!(
            with_two.contains("@:context(modal: Modal<.{ page: Int, title: String }, String>)\nglobal fn view() -> UiNode"),
            "{with_two}"
        );
        // Changing result type on record-props modal preserves `.{ page: Int, title: String }`!
        let m2 = parse_ui_document(&with_two, (1920, 1080));
        let changed_r = set_entry_close_callback(&with_two, m2.outline.active_entry().unwrap(), Some("Bool"));
        assert!(
            changed_r.contains("@:context(modal: Modal<.{ page: Int, title: String }, Bool>)\nglobal fn view() -> UiNode"),
            "{changed_r}"
        );
        let diags = hiraku_engine::authoring::check_ui_source("ui/modal_props.hks", &changed_r);
        assert!(diags.is_empty(), "edited modal signature must compile cleanly: {diags:?}\n{changed_r}");

        // Removing both props restores `Modal<Unit, Bool>`.
        let m3 = parse_ui_document(&changed_r, (1920, 1080));
        let rem1 = remove_entry_param(&changed_r, m3.outline.active_entry().unwrap(), "page");
        assert!(rem1.contains("@:context(modal: Modal<.{ title: String }, Bool>)"), "{rem1}");
        let m4 = parse_ui_document(&rem1, (1920, 1080));
        let rem2 = remove_entry_param(&rem1, m4.outline.active_entry().unwrap(), "title");
        assert!(rem2.contains("@:context(modal: Modal<Unit, Bool>)"), "{rem2}");

        // Switching to Non-Modal removes `@:context(modal: ...)` cleanly.
        let m5 = parse_ui_document(&rem2, (1920, 1080));
        let non_modal = set_entry_close_callback(&rem2, m5.outline.active_entry().unwrap(), None);
        assert_eq!(non_modal, "global fn view() -> UiNode {\n    box {}\n}\n");

        // Converting a non-modal entry with regular params folds them into `Modal<.{ ... }, R>`
        // and never emits a 2-param modal signature.
        let non_modal_with_param = "global fn view(page: Int) -> UiNode {\n    box {}\n}\n";
        let m6 = parse_ui_document(non_modal_with_param, (1920, 1080));
        let folded = set_entry_close_callback(
            non_modal_with_param,
            m6.outline.active_entry().unwrap(),
            Some("Bool"),
        );
        assert_eq!(
            folded,
            "@:context(modal: Modal<.{ page: Int }, Bool>)\nglobal fn view() -> UiNode {\n    box {}\n}\n"
        );

        // Sibling context parameters are preserved when editing or removing `modal`.
        let with_sibling = "@:context(theme: Int, modal: Modal<Unit, Bool>)\nglobal fn view() -> UiNode {\n    box {}\n}\n";
        let ms = parse_ui_document(with_sibling, (1920, 1080));
        let sib_edited = set_entry_close_callback(
            with_sibling,
            ms.outline.active_entry().unwrap(),
            Some("String"),
        );
        assert_eq!(
            sib_edited,
            "@:context(theme: Int, modal: Modal<Unit, String>)\nglobal fn view() -> UiNode {\n    box {}\n}\n"
        );
        let ms2 = parse_ui_document(&sib_edited, (1920, 1080));
        let sib_removed = set_entry_close_callback(
            &sib_edited,
            ms2.outline.active_entry().unwrap(),
            None,
        );
        assert_eq!(
            sib_removed,
            "@:context(theme: Int)\nglobal fn view() -> UiNode {\n    box {}\n}\n"
        );
    }

    #[test]
    fn p1_12_large_valid_font_sizes_do_not_panic_on_wide_or_narrow_canvas() {
        for (fs, canvas) in [(700, (1920, 1080)), (1024, (1920, 1080)), (1024, (320, 240))] {
            let src = format!(
                "global fn view() -> UiNode {{\n    box {{\n        text(\"X\").fontSize({fs})\n    }}\n}}\n"
            );
            let model = parse_ui_document(&src, canvas);
            assert!(model.parse_error.is_none());
            let txt = model.nodes.iter().find(|n| n.kind == UiWidgetKind::Text).unwrap();
            assert!(txt.resolved_rect[2].is_finite() && txt.resolved_rect[2] > 0.0);
            assert!(txt.resolved_rect[3].is_finite() && txt.resolved_rect[3] > 0.0);
        }
    }

    #[test]
    fn p1_13_resizing_weighted_flow_child_commits_only_cross_axis() {
        let src = r#"global fn view() -> UiNode {
    box {
        row {
            button { text("Weighted") }.weight(1).height(60)
            button { text("Fixed") }.size(200, 60)
        }.fillWidth()
    }
}
"#;
        let model = parse_ui_document(src, (1920, 1080));
        let weighted_btn = model
            .nodes
            .iter()
            .find(|n| n.kind == UiWidgetKind::Button && n.layout.weight == Some(1.0))
            .expect("weighted button");

        // Resize vertically (and even if a width value is passed, horizontal main axis is protected!)
        let updated = apply_canvas_resize_via_hks_in_entry(
            src,
            "ui/weighted.hks",
            None,
            weighted_btn.id,
            None,
            (1920, 1080),
            Some(900.0),
            Some(120.0),
        )
        .expect("resize weighted button");
        assert!(updated.contains(".height(120)"), "cross axis height must update:\n{updated}");
        assert!(
            !updated.contains(".width(") && !updated.contains(".size(900"),
            "must NEVER inject explicit main-axis width alongside .weight(1):\n{updated}"
        );
        let diags = hiraku_engine::authoring::check_ui_source("ui/weighted.hks", &updated);
        assert!(diags.is_empty(), "resized weighted row child must compile cleanly: {diags:?}\n{updated}");

        // Also verify weighted button with NO initial `.height(...)` only inserts `.height(...)`, not `.size(w, h)`!
        let src_no_h = r#"global fn view() -> UiNode {
    box {
        row {
            button { text("Weighted") }.weight(1)
        }.fillWidth()
    }
}
"#;
        let m_no_h = parse_ui_document(src_no_h, (1920, 1080));
        let wbtn = m_no_h
            .nodes
            .iter()
            .find(|n| n.kind == UiWidgetKind::Button)
            .unwrap();
        let upd_no_h = apply_canvas_resize_via_hks(
            src_no_h,
            "ui/weighted2.hks",
            wbtn.id,
            (1920, 1080),
            wbtn.resolved_rect[2],
            140.0,
        )
        .expect("resize weighted without height");
        assert!(upd_no_h.contains(".height(140)"), "{upd_no_h}");
        assert!(!upd_no_h.contains(".size(") && !upd_no_h.contains(".width("), "{upd_no_h}");
    }

    #[test]
    fn p2_1_to_p2_4_cross_axis_vw_vh_flow_pct_owner_spans_and_repeated_position() {
        // P2-1: Cross-axis `.vh` on X and `.vw` on Y use viewport height and width respectively!
        let vp_src = r#"global fn view() -> UiNode {
    box {
        text("Cross").position(.vh(10), .vw(10))
    }
}
"#;
        let m_vp = parse_ui_document(vp_src, (1920, 1080));
        let txt_vp = m_vp.nodes.iter().find(|n| n.kind == UiWidgetKind::Text).unwrap();
        // X = 216px = 20% of 1080 (height -> .vh(20)); Y = 384px = 20% of 1920 (width -> .vw(20)).
        let moved_vp = apply_canvas_move_via_hks(vp_src, "ui/vp.hks", txt_vp.id, (1920, 1080), 216.0, 384.0)
            .expect("cross-axis vh/vw move");
        assert!(
            moved_vp.contains(".position(.vh(20), .vw(20))"),
            "expected .vh(20) on X (216/1080) and .vw(20) on Y (384/1920), got:\n{moved_vp}"
        );

        // P2-2: Flow `%` resize deducts parent padding (1000 - 2*100 = 800px content -> 480px = 60%, not 48%).
        let pad_src = r#"global fn view() -> UiNode {
    box {
        column {
            box {}.width(.pct(50)).height(40)
        }.width(1000).paddingX(100)
    }
}
"#;
        let m_pad = parse_ui_document(pad_src, (1920, 1080));
        let child_box = m_pad.nodes.iter().find(|n| n.depth == 2).unwrap();
        assert!((child_box.sizing_reference_rect[2] - 800.0).abs() < 1.0);
        let resized_pad = apply_canvas_resize_via_hks_in_entry(
            pad_src,
            "ui/pad.hks",
            None,
            child_box.id,
            None,
            (1920, 1080),
            Some(480.0),
            None,
        )
        .expect("padded pct resize");
        assert!(
            resized_pad.contains(".width(.pct(60))"),
            "expected .pct(60) against 800px content width, got:\n{resized_pad}"
        );

        // P2-3a: `.width(100).fillWidth()` removes shadowing `.fillWidth()` and updates width!
        let sh_src = r#"global fn view() -> UiNode {
    box {
        box {}.width(100).fillWidth().height(80)
    }
}
"#;
        let m_sh = parse_ui_document(sh_src, (1920, 1080));
        let sh_box = m_sh.nodes.iter().find(|n| n.depth == 1).unwrap();
        let res_sh = apply_canvas_resize_via_hks_in_entry(
            sh_src,
            "ui/sh.hks",
            None,
            sh_box.id,
            None,
            (1920, 1080),
            Some(350.0),
            None,
        )
        .expect("shorthand resize");
        assert!(
            !res_sh.contains(".fillWidth()") && res_sh.contains(".width(350)"),
            "expected .fillWidth() superseded by .width(350), got:\n{res_sh}"
        );

        // P2-3b: `.size(width: .pct(80)).size(height: 360)` updates occurrence 0 width & occurrence 1 height!
        let two_size_src = r#"global fn view() -> UiNode {
    box {
        box {}.size(width: .pct(50)).size(height: 360)
    }
}
"#;
        let m_ts = parse_ui_document(two_size_src, (1920, 1080));
        let ts_box = m_ts.nodes.iter().find(|n| n.depth == 1).unwrap();
        let res_ts = apply_canvas_resize_via_hks_in_entry(
            two_size_src,
            "ui/ts.hks",
            None,
            ts_box.id,
            None,
            (1920, 1080),
            Some(480.0),
            Some(420.0),
        )
        .expect("two-size resize");
        assert!(
            res_ts.contains(".size(width: .pct(25)).size(height: 420)"),
            "expected occurrence 0 width -> .pct(25) and occurrence 1 height -> 420, got:\n{res_ts}"
        );

        // P2-4: Repeated `.position(.pct(50), 20, anchor: .center).position(y: 40)` preserves X and anchor!
        let rep_pos_src = r#"global fn view() -> UiNode {
    box {
        box {}.size(200, 100).position(.pct(50), 20, anchor: .center).position(y: 40)
    }
}
"#;
        let m_rp = parse_ui_document(rep_pos_src, (1920, 1080));
        let rp_box = m_rp.nodes.iter().find(|n| n.depth == 1).unwrap();
        let pos = rp_box.layout.position.expect("position parsed");
        assert_eq!(pos.x, DimensionValue::Pct(50.0));
        assert_eq!(pos.y, DimensionValue::Px(40.0));
        assert_eq!(pos.anchor, UiAnchor::Center);
        // Center at x=960, y=40 with size 200x100 -> top-left at (860, -10)
        assert!((rp_box.resolved_rect[0] - 860.0).abs() < 1.0, "{:?}", rp_box.resolved_rect);
        assert!((rp_box.resolved_rect[1] - (-10.0)).abs() < 1.0, "{:?}", rp_box.resolved_rect);

        // Moving repeated `.position` edits occurrence 0's X (in .pct) and occurrence 1's Y (in px)!
        let moved_rp = apply_canvas_move_via_hks(rep_pos_src, "ui/rp.hks", rp_box.id, (1920, 1080), 380.0, 150.0)
            .expect("move repeated position");
        // Center becomes (380+100=480 -> 25% of 1920, 150+50=200px)
        assert!(
            moved_rp.contains(".position(.pct(25), 20, anchor: .center).position(y: 200)"),
            "expected per-axis occurrence update on repeated .position, got:\n{moved_rp}"
        );
    }

    #[test]
    fn p2_8_preview_supports_design_viewport_consumable_safe_area_scroll_padding_and_vertical_slider() {
        // 1. `.viewport(.design)` on a 4:3 canvas (1200x900) sizes root to 1200x675 (16:9).
        let design_src = "global fn view() -> UiNode {\n    box {}.viewport(.design)\n}\n";
        let m_design = parse_ui_document_entry_with_env(
            design_src,
            &UiPreviewEnvironment::from_canvas((1200, 900)).with_design_size((1920, 1080)),
            None,
        );
        assert!((m_design.nodes[0].resolved_rect[2] - 1200.0).abs() < 1.0);
        assert!(
            (m_design.nodes[0].resolved_rect[3] - 675.0).abs() < 1.0,
            "expected 16:9 design height 675 on 1200x900 canvas, got {:?}",
            m_design.nodes[0].resolved_rect
        );

        // 2. Consumable `.safeArea()` applies insets once per branch (not double-applied).
        let sa_src = r#"global fn view() -> UiNode {
    box {
        column {
            box {}.size(100, 40)
        }.safeArea().padding(10)
    }.safeArea().padding(5)
}
"#;
        let m_sa = parse_ui_document_entry_with_env(
            sa_src,
            &UiPreviewEnvironment::from_canvas((1920, 1080))
                .with_safe_area_insets([20.0, 0.0, 0.0, 0.0]),
            None,
        );
        let col = m_sa.nodes.iter().find(|n| n.kind == UiWidgetKind::Column).unwrap();
        let leaf = m_sa.nodes.iter().find(|n| n.depth == 2).unwrap();
        assert!((col.resolved_rect[1] - 25.0).abs() < 1.0, "outer safeArea+5 = 25, got {:?}", col.resolved_rect);
        assert!((leaf.resolved_rect[1] - 35.0).abs() < 1.0, "inner safeArea must NOT double apply (25+10=35), got {:?}", leaf.resolved_rect);

        // 3. Vertical slider measures 48x320 while horizontal measures 320x48, and scroll applies padding to inner content.
        let sl_src = r#"global fn view() -> UiNode {
    scroll {
        slider(0.5, 0.0, 1.0).vertical()
        slider(0.5, 0.0, 1.0)
    }.padding(24)
}
"#;
        let m_sl = parse_ui_document(sl_src, (1920, 1080));
        let sliders: Vec<_> = m_sl.nodes.iter().filter(|n| n.kind == UiWidgetKind::Slider).collect();
        assert_eq!(sliders.len(), 2);
        assert!((sliders[0].resolved_rect[0] - 24.0).abs() < 1.0, "scroll inner padding x=24: {:?}", sliders[0].resolved_rect);
        assert!((sliders[0].resolved_rect[1] - 24.0).abs() < 1.0, "scroll inner padding y=24: {:?}", sliders[0].resolved_rect);
        assert!((sliders[0].resolved_rect[2] - 48.0).abs() < 1.0 && (sliders[0].resolved_rect[3] - 320.0).abs() < 1.0);
        assert!((sliders[1].resolved_rect[2] - 320.0).abs() < 1.0 && (sliders[1].resolved_rect[3] - 48.0).abs() < 1.0);
    }

    #[test]
    fn r2_p0_1_stale_flow_reorder_rejects_mutated_source_and_shifted_utf8_spans() {
        let initial_src = r#"global fn first() -> UiNode {
    box {
        grid(2) {
            box {}.size(100, 100)
            button { text("B") }.size(100, 100)
            text("C").size(100, 100)
            box {}.size(100, 100)
        }.width(220).gap(20)
    }
}

global fn second() -> UiNode {
    box {
        text("Untouched").size(120, 40)
    }
}
"#;
        let stale_snapshot = parse_ui_document_entry(initial_src, (1920, 1080), Some("first"));
        let grid = stale_snapshot
            .nodes
            .iter()
            .find(|n| n.kind == UiWidgetKind::Grid)
            .expect("grid");
        let item0 = grid.children[0];

        // Simulate an undo / external edit during drag that changes declaration order and adds
        // multibyte UTF-8 characters so every old byte offset is stale or mid-codepoint!
        let undone_src = r#"// 撤销后的中文注释偏移测试
global fn second() -> UiNode {
    box {
        text("保留内容").size(120, 40)
    }
}

global fn first() -> UiNode {
    box {
        grid(2) {
            button { text("B") }.size(100, 100)
            box {}.size(100, 100)
            text("C").size(100, 100)
            box {}.size(100, 100)
        }.width(220).gap(20)
    }
}
"#;
        // Must NEVER panic on UTF-8 boundary and MUST return None (refuse stale reorder).
        assert!(
            reorder_widget_to_sibling_index(undone_src, &stale_snapshot, item0, 3, (1920, 1080))
                .is_none(),
            "stale pre-drag snapshot must never rewrite mutated source"
        );
        assert!(
            move_widget_sibling(undone_src, &stale_snapshot, item0, false, (1920, 1080)).is_none(),
            "stale pre-drag snapshot must never swap siblings in mutated source"
        );
    }

    #[test]
    fn r2_p1_4_screen_drawer_preserves_custom_modal_ident_comments_and_unrelated_params() {
        // 1. Custom modal context name `close` is preserved on result-type & prop edits.
        let src_close = r#"@:context(close: Modal<String, Bool>)
global fn confirm() -> UiNode {
    box {
        text(close.props).fontSize(32).color(1, 1, 1, 1)
        button { text("Yes") }.onClick {
            close.close(true)
        }
    }
}
"#;
        let m0 = parse_ui_document(src_close, (1920, 1080));
        let e0 = m0.outline.active_entry().unwrap();
        assert_eq!(e0.modal_context_param_name(), Some("close"));

        let r_changed = set_entry_close_callback(src_close, e0, Some("String"));
        assert!(
            r_changed.contains("@:context(close: Modal<String, String>)"),
            "must preserve `close` context ident when changing R:\n{r_changed}"
        );
        let with_prop = upsert_entry_param(src_close, e0, "title", "String");
        assert!(
            with_prop.contains("@:context(close: Modal<.{ value: String, title: String }, Bool>)"),
            "must preserve `close` context ident when adding prop:\n{with_prop}"
        );

        // 2. Comment-aware AST record prop editing preserves comments inside `.{ ... }`!
        let commented_rec = r#"@:context(close: Modal<.{ /* keep title */ title: String, count: Int }, Bool>)
global fn confirm() -> UiNode {
    box {
        button { text("Yes") }.onClick { close.close(true) }
    }
}
"#;
        let mc = parse_ui_document(commented_rec, (1920, 1080));
        let ec = mc.outline.active_entry().unwrap();
        let rec_r = set_entry_close_callback(commented_rec, ec, Some("Int"));
        assert!(
            rec_r.contains("@:context(close: Modal<.{ /* keep title */ title: String, count: Int }, Int>)"),
            "changing R must preserve `close` and record comments:\n{rec_r}"
        );
        let rec_add = upsert_entry_param(commented_rec, ec, "flag", "Bool");
        assert!(
            rec_add.contains("/* keep title */ title: String, count: Int, flag: Bool"),
            "adding record field must preserve comment:\n{rec_add}"
        );
        let rec_upd = upsert_entry_param(commented_rec, ec, "count", "Float");
        assert!(
            rec_upd.contains("/* keep title */ title: String, count: Float"),
            "updating record field type must preserve comment:\n{rec_upd}"
        );
        let rec_rem = remove_entry_param(commented_rec, ec, "count");
        assert!(
            rec_rem.contains("/* keep title */ title: String"),
            "removing sibling record field must preserve comment:\n{rec_rem}"
        );
        assert!(!rec_rem.contains("count"), "{rec_rem}");

        // 3. Unrelated ordinary parameters named `close` or `modal` are NEVER deleted by name!
        let ord_named_close = "global fn view(close: Bool, modal: Int) -> UiNode {\n    box {}\n}\n";
        let mo = parse_ui_document(ord_named_close, (1920, 1080));
        let eo = mo.outline.active_entry().unwrap();
        assert!(eo.close_return_type.is_none(), "Bool/Int params named close/modal are NOT modal callbacks");
        assert_eq!(
            set_entry_close_callback(ord_named_close, eo, None),
            ord_named_close,
            "switching to non-modal must not delete ordinary params named close/modal"
        );
        // Converting unused typed ordinary params keeps `close` and `modal` in props (never drops by name).
        let ord_folded = set_entry_close_callback(ord_named_close, eo, Some("Unit"));
        assert!(
            ord_folded.contains("Modal<.{ close: Bool, modal: Int }, Unit>"),
            "must preserve ordinary params named close/modal when folding:\n{ord_folded}"
        );

        // 4. Ordinary param referenced in body refuses unsafe silent conversion!
        let referenced_param = "global fn view(page: Int) -> UiNode {\n    box {\n        text(f\"${page}\")\n    }\n}\n";
        let mr = parse_ui_document(referenced_param, (1920, 1080));
        assert_eq!(
            set_entry_close_callback(referenced_param, mr.outline.active_entry().unwrap(), Some("Bool")),
            referenced_param,
            "must refuse silent conversion when regular param is referenced in body"
        );

        // 5. Removing first, middle, and last sibling context preserves other contexts.
        for (src, expected) in [
            (
                "@:context(close: Modal<Unit, Bool>, theme: Int)\nglobal fn view() -> UiNode { box {} }\n",
                "@:context(theme: Int)\nglobal fn view() -> UiNode { box {} }\n",
            ),
            (
                "@:context(a: Int, close: Modal<Unit, Bool>, b: String)\nglobal fn view() -> UiNode { box {} }\n",
                "@:context(a: Int, b: String)\nglobal fn view() -> UiNode { box {} }\n",
            ),
            (
                "@:context(a: Int, close: Modal<Unit, Bool>)\nglobal fn view() -> UiNode { box {} }\n",
                "@:context(a: Int)\nglobal fn view() -> UiNode { box {} }\n",
            ),
        ] {
            let m = parse_ui_document(src, (1920, 1080));
            let res = set_entry_close_callback(src, m.outline.active_entry().unwrap(), None);
            assert_eq!(res, expected, "sibling context removal mismatch for:\n{src}");
        }

        // 6. `update_helper_function` preserves leading `@:context(...)` attributes on helpers.
        let helper_src = "@:context(modal: Modal<Unit, Bool>)\nfn closeBtn() -> UiNode {\n    button { text(\"X\") }.onClick { modal.close(false) }\n}\n\nglobal fn view() -> UiNode {\n    box {}\n}\n";
        let mh = parse_ui_document(helper_src, (1920, 1080));
        let h = &mh.outline.helpers[0];
        let h_upd = update_helper_function(
            helper_src,
            h,
            false,
            "closeBtn",
            "",
            "UiNode",
            "button { text(\"Close\") }.onClick { modal.close(false) }",
        );
        assert!(
            h_upd.starts_with("@:context(modal: Modal<Unit, Bool>)\nfn closeBtn() -> UiNode"),
            "update_helper_function must preserve leading attributes:\n{h_upd}"
        );
    }

    #[test]
    fn r2_p1_6_expression_valued_weight_protects_main_axis_from_resize() {
        let src = r#"global fn view() -> UiNode {
    let share = 1.0
    row {
        button { text("Continue") }.weight(share).height(60)
    }.size(800, 120)
}
"#;
        let model = parse_ui_document(src, (1920, 1080));
        let btn = model
            .nodes
            .iter()
            .find(|n| n.kind == UiWidgetKind::Button)
            .expect("weighted button");
        assert!(btn.layout.has_weight_modifier, "expression-valued .weight(share) must set has_weight_modifier");
        assert_eq!(
            weighted_main_axis(&model, btn),
            Some(FlowMainAxis::Horizontal),
            "Row child with .weight(share) must lock Horizontal main axis"
        );

        // Horizontal-only resize must be a strict no-op (never inject `.width(...)`).
        let h_only = apply_canvas_resize_via_hks_in_entry(
            src,
            "ui/expr_weight.hks",
            None,
            btn.id,
            None,
            (1920, 1080),
            Some(500.0),
            None,
        )
        .expect("horizontal resize should no-op cleanly");
        assert_eq!(h_only, src, "horizontal resize on .weight(share) must not touch source");

        // Corner resize must mutate ONLY `.height(90)` and NEVER add `.width(...)`.
        let corner = apply_canvas_resize_via_hks_in_entry(
            src,
            "ui/expr_weight.hks",
            None,
            btn.id,
            None,
            (1920, 1080),
            Some(500.0),
            Some(90.0),
        )
        .expect("corner resize should update cross axis only");
        assert!(corner.contains(".weight(share)"), "{corner}");
        assert!(corner.contains(".height(90)"), "{corner}");
        assert!(!corner.contains(".width("), "must NEVER emit .width alongside .weight(share):\n{corner}");
        let diags = hiraku_engine::authoring::check_ui_source("ui/expr_weight.hks", &corner);
        assert!(diags.is_empty(), "resized expression-weighted UI must compile cleanly: {diags:?}\n{corner}");
    }

    #[test]
    fn r2_p1_7_startup_binding_respects_active_entry_and_validates_role_signatures() {
        let mut proj = crate::model::EditorProject::load_embedded_demo();

        // 1. Multi-export UI file binds the explicitly selected `second` entry (not `first`).
        let multi_settings = r#"@:context(modal: Modal<Unit, Unit>)
global fn first() -> UiNode {
    box { text("First") }
}

@:context(modal: Modal<Unit, Unit>)
global fn second() -> UiNode {
    box { text("Second") }
}
"#;
        proj.documents.insert(
            "ui/settings.hks".into(),
            crate::model::project::ScriptDocument::from_source(
                "ui/settings.hks".into(),
                multi_settings.into(),
                false,
            ),
        );
        assert!(proj.bind_ui_screen_entry_in_startup("ui/settings.hks", Some("second"), "settings"));
        let startup = &proj.documents["startup.hks"].source;
        assert!(
            startup.contains("ui.set(roles.settings, @ui.settings.second)"),
            "expected selected entry `second` to be bound:\n{startup}"
        );
        assert!(!startup.contains("@ui.settings.first"), "{startup}");

        // 2. Reject `Modal<Unit, Bool>`, non-Unit props `Modal<String, String>`, and extra context
        //    on `title` role without touching `startup.hks`!
        let startup_before = proj.documents["startup.hks"].source.clone();
        for (label, bad_src) in [
            (
                "bool-returning title",
                "@:context(modal: Modal<Unit, Bool>)\nglobal fn view() -> UiNode { box {} }\n",
            ),
            (
                "non-unit props title",
                "@:context(modal: Modal<String, String>)\nglobal fn view() -> UiNode { box {} }\n",
            ),
            (
                "extra context title",
                "@:context(theme: Int, modal: Modal<Unit, Unit>)\nglobal fn view() -> UiNode { box {} }\n",
            ),
        ] {
            proj.documents.insert(
                "ui/title.hks".into(),
                crate::model::project::ScriptDocument::from_source(
                    "ui/title.hks".into(),
                    bad_src.into(),
                    false,
                ),
            );
            assert!(
                !proj.bind_ui_screen_entry_in_startup("ui/title.hks", Some("view"), "title"),
                "{label} must be rejected"
            );
            assert_eq!(
                proj.documents["startup.hks"].source, startup_before,
                "{label} must leave startup.hks unchanged"
            );
        }

        // 3. Reject modal component bound to `dialogue` role, and validate `loading` `(Float) -> UiNode`.
        proj.documents.insert(
            "ui/bad_dialogue.hks".into(),
            crate::model::project::ScriptDocument::from_source(
                "ui/bad_dialogue.hks".into(),
                "@:context(modal: Modal<Unit, Unit>)\nglobal fn view() -> UiNode { box {} }\n".into(),
                false,
            ),
        );
        assert!(!proj.bind_ui_screen_entry_in_startup("ui/bad_dialogue.hks", Some("view"), "dialogue"));
        assert_eq!(proj.documents["startup.hks"].source, startup_before);

        proj.documents.insert(
            "ui/loading.hks".into(),
            crate::model::project::ScriptDocument::from_source(
                "ui/loading.hks".into(),
                "global fn bad() -> UiNode { box {} }\nglobal fn ok(progress: Float) -> UiNode { box {} }\n".into(),
                false,
            ),
        );
        assert!(!proj.bind_ui_screen_entry_in_startup("ui/loading.hks", Some("bad"), "loading"));
        assert!(proj.bind_ui_screen_entry_in_startup("ui/loading.hks", Some("ok"), "loading"));
        assert!(
            proj.documents["startup.hks"]
                .source
                .contains("ui.set(roles.loading, @ui.loading.ok)")
        );
    }

    #[test]
    fn r2_p2_5_multi_row_grid_pct_height_uses_resolved_track_height() {
        // 2x2 grid of 400x400 -> each row track is 200px tall.
        // Child 0 has `.height(.pct(50))` -> resolved height is 100px inside a 200px track.
        let grid_src = r#"global fn view() -> UiNode {
    box {
        grid(2) {
            box {}.width(100).height(.pct(50))
            box {}.width(100).height(40)
            box {}.width(100).height(40)
            box {}.width(100).height(40)
        }.size(400, 400)
    }
}
"#;
        let m = parse_ui_document(grid_src, (1920, 1080));
        let grid = m.nodes.iter().find(|n| n.kind == UiWidgetKind::Grid).unwrap();
        let child0 = m.node(grid.children[0]).unwrap();
        assert!(
            (child0.resolved_rect[3] - 100.0).abs() < 1.0,
            "expected 50% of 200px track = 100px, got {:?}",
            child0.resolved_rect
        );
        assert!(
            (child0.sizing_reference_rect[3] - 200.0).abs() < 1.0,
            "expected multi-row grid track reference height 200px (NOT child's own 100px), got {:?}",
            child0.sizing_reference_rect
        );

        let resized = apply_canvas_resize_via_hks_in_entry(
            grid_src,
            "ui/grid_pct.hks",
            None,
            child0.id,
            None,
            (1920, 1080),
            None,
            Some(150.0),
        )
        .expect("resize multi-row grid pct height");
        assert!(
            resized.contains(".height(.pct(75))"),
            "150px in 200px track must write .height(.pct(75)), got:\n{resized}"
        );
    }

    #[test]
    fn r2_p2_6_one_axis_resize_of_fill_with_explicit_height_preserves_height() {
        let src = r#"global fn view() -> UiNode {
    box {
        box {}.fill().height(40)
    }.size(800, 600)
}
"#;
        let m = parse_ui_document(src, (1920, 1080));
        let child = m.nodes.iter().find(|n| n.depth == 1).unwrap();
        let resized = apply_canvas_resize_via_hks_in_entry(
            src,
            "ui/fill_height.hks",
            None,
            child.id,
            None,
            (1920, 1080),
            Some(300.0),
            None,
        )
        .expect("width-only resize of .fill().height(40)");
        assert!(resized.contains(".height(40)"), "explicit height must remain:\n{resized}");
        assert!(resized.contains(".width(300)"), "width must be updated:\n{resized}");
        assert!(
            !resized.contains(".fillHeight()"),
            "must NOT reinsert .fillHeight() over explicit .height(40):\n{resized}"
        );
        let diags = hiraku_engine::authoring::check_ui_source("ui/fill_height.hks", &resized);
        assert!(diags.is_empty(), "{diags:?}\n{resized}");
    }

    #[test]
    fn scroll_both_axis_and_drag_scroll_modifier_parse_and_solve_in_ui_editor() {
        let src = r#"global fn view() -> UiNode {
    box {
        scroll(.both) {
            box {}.size(600, 400)
        }.size(240, 180).dragScroll()
    }.size(800, 600)
}
"#;
        let m = parse_ui_document(src, (800, 600));
        let scroll = m
            .nodes
            .iter()
            .find(|n| n.kind == UiWidgetKind::Scroll)
            .expect("scroll node");
        assert_eq!(scroll.layout.scroll_axis, UiScrollAxis::Both);
        assert!(
            (scroll.resolved_rect[2] - 240.0).abs() < 1.0
                && (scroll.resolved_rect[3] - 180.0).abs() < 1.0,
            "expected scroll viewport 240x180, got {:?}",
            scroll.resolved_rect
        );
        let drag_mod = scroll
            .modifiers
            .iter()
            .find(|m| m.method == "dragScroll")
            .expect("dragScroll modifier");
        assert_eq!(drag_mod.category, UiModifierCategory::Layout);
        let child = m.node(scroll.children[0]).expect("scroll child");
        assert!(
            (child.resolved_rect[2] - 600.0).abs() < 1.0
                && (child.resolved_rect[3] - 400.0).abs() < 1.0,
            "scroll(.both) child must preserve full 600x400 size without clipping to viewport, got {:?}",
            child.resolved_rect
        );
    }
}
