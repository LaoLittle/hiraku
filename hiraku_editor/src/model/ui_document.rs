//! Structured AST model and lossless span-based editor for Hiraku UI component documents (`ui/*.hks`).
//!
//! Parses any UI `.hks` file via `hiraku_script::parse_program`, extracts its module outline
//! (imports, module `global var`/`let` state, helper functions, and all exported `global fn` UI
//! entry points), walks its visual widget hierarchy (`canvas`, `screen`, `column`, `row`, `image`,
//! `art`, `text`, `button`, `choiceOptions`, `slider`, `toggle`, `checkbox`, `textInput`,
//! `scroll`/`scrollable`, `progress`, `spacer`, plus structural `if`/`else`/`while` blocks),
//! captures all engine UI modifiers with lossless spans, resolves logical canvas rectangles for
//! both `.abs(x, y)` and `.rel(px, py)` coordinates, and applies lossless span edits back to the
//! HKS source while preserving surrounding helpers, imports, shaders, comments, and reactive
//! bindings.

use std::hash::{BuildHasher, Hash, Hasher};
use std::ops::Range;
use std::sync::LazyLock;

use hiraku_schema::{
    ArgProjection, AssetKind, CallableKey, CallableRole, ColorEncoding, ExpressionMode,
    FluentModifierSchema, InvocationSchema, InvocationVariantSchema, NumericLiteral, NumericPolicy,
    NumericRange, ParamDecl, ParamId, ParamNames, ParameterOmission, PluginSchemaBundle,
    PreviewCapability, ProjectedProperty, PropertyLiteral, PropertySchema, PropertySubType,
    ScriptDomain, SignatureKey, UiMeta, ValueDomain,
};
use hiraku_script::{
    Span,
    ast::{Block, Expr, ExprKind, Stmt, TypeExpr, TypeExprKind},
    cst::SyntaxTree,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiWidgetKind {
    Canvas,
    Column,
    Row,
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
            Self::Canvas => "Canvas",
            Self::Column => "Column",
            Self::Row => "Row",
            Self::Image => "Image",
            Self::Text => "Text",
            Self::Button => "Button",
            Self::ChoiceOptions => "ChoiceOptions",
            Self::Slider => "Slider",
            Self::Toggle => "Toggle",
            Self::Checkbox => "Checkbox",
            Self::TextInput => "TextInput",
            Self::Scroll => "Scrollable",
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
            Self::Canvas
                | Self::Column
                | Self::Row
                | Self::Button
                | Self::ChoiceOptions
                | Self::Scroll
                | Self::Toggle
                | Self::IfBranch
                | Self::ElseBranch
                | Self::LoopBlock
        )
    }

    pub fn is_control_flow(self) -> bool {
        matches!(self, Self::IfBranch | Self::ElseBranch | Self::LoopBlock)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiCoordUnit {
    Abs,
    Rel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiInsertWidgetKind {
    Image,
    Text,
    Button,
    ImageButton,
    Column,
    Row,
    Slider,
    Toggle,
    Checkbox,
    Scrollable,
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
/// (supporting project helper aliases `"scroll"` -> `"scrollable"` and `"art"` -> `"image"`).
pub fn ui_widget_invocation_schema(callee: &str) -> Option<&'static InvocationSchema> {
    if let Some(exact) = ui_exact_widget_invocation_schema(callee) {
        return Some(exact);
    }
    let alias = match callee {
        "scroll" => "scrollable",
        "art" => "image",
        _ => return None,
    };
    ui_exact_widget_invocation_schema(alias)
}

/// Returns `true` when `callee` is declared with [`CallableRole::ContentBuilder`] in
/// `universal_schema_bundle(ScriptDomain::Ui)` (`screen`, `canvas`, `column`, `row`,
/// `scrollable`, `button`, `toggle`, `choiceOptions`).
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
        | Stmt::LetDestructure { span, .. }
        | Stmt::Global { span, .. }
        | Stmt::Assign { span, .. }
        | Stmt::While { span, .. }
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
        | Stmt::LetDestructure { span, .. }
        | Stmt::Global { span, .. }
        | Stmt::Assign { span, .. }
        | Stmt::While { span, .. }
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
    bundle: &PluginSchemaBundle,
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

    // Check constructor applicability in `bundle`: if applicable ONLY to `screen` / `canvas`,
    // classify as `UiModifierCategory::Screen` (except `panel`, which toggles panel chrome style).
    let applicable_constructors: Vec<&str> = bundle
        .invocations
        .iter()
        .filter(|c| {
            c.callable.domain == ScriptDomain::Ui
                && c.callable.receiver_type.is_none()
                && c.fluent_modifier(method).is_some()
        })
        .map(|c| c.callable.public_name.as_str())
        .collect();
    if !applicable_constructors.is_empty()
        && applicable_constructors
            .iter()
            .all(|&c| matches!(c, "screen" | "canvas"))
        && method != "panel"
    {
        return UiModifierCategory::Screen;
    }

    if matches!(method, "visible" | "enabled" | "hoveredWhenDisabled") {
        return UiModifierCategory::State;
    }
    if matches!(
        method,
        "clip" | "stretch" | "flipX" | "rotation" | "vertical" | "range" | "scrollSpeed" | "defaultScrollAnchor"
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
            format_fallback_param_seed(bundle, param)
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

fn format_fallback_param_seed(bundle: &PluginSchemaBundle, param: &ParamDecl) -> String {
    if param.type_name.contains("Duration") {
        return "300ms".into();
    }
    match &param.domain {
        ValueDomain::Bool => "true".into(),
        ValueDomain::Int => "0".into(),
        ValueDomain::Float => "0.0".into(),
        ValueDomain::String => "\"\"".into(),
        ValueDomain::List { .. } => "[]".into(),
        ValueDomain::Optional(inner) => match &inner.domain {
            ValueDomain::String => "\"ui/placeholder\"".into(),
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
pub struct UiPairProp {
    pub unit: UiCoordUnit,
    pub a: f32,
    pub b: f32,
    /// Span of the modifier call (e.g. `.at(.abs(x, y))` or the helper argument span).
    pub call_span: Range<usize>,
    /// Span of the inner argument expression (e.g. `.abs(x, y)`).
    pub arg_span: Range<usize>,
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
    pub position: Option<UiPairProp>,
    pub size: Option<UiPairProp>,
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
    pub gap: f32,
    pub padding: f32,
    pub centered: bool,
    pub on_click_raw: Option<String>,
    pub on_click_span: Option<Range<usize>>,
    pub on_click_call_span: Option<Range<usize>>,
    pub modifiers: Vec<UiModifier>,
    pub helper_art: Option<UiHelperArtSpans>,
    /// Resolved logical canvas rectangle `[x, y, width, height]` in project canvas coordinates.
    pub resolved_rect: [f32; 4],
    pub children: Vec<usize>,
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
    pub span: Range<usize>,
}

#[derive(Clone, Debug)]
pub struct UiHelperFnDecl {
    pub exported: bool,
    pub name: String,
    pub params: Vec<UiParamDecl>,
    pub return_type_raw: Option<String>,
    pub span: Range<usize>,
    pub body_span: Range<usize>,
}

#[derive(Clone, Debug)]
pub struct UiEntryPointDecl {
    pub name: String,
    pub params: Vec<UiParamDecl>,
    /// `None` = non-modal; `Some("Unit")` = `close: Fn() -> Unit`; `Some(T)` = `close: Fn(T) -> Unit`.
    pub close_return_type: Option<String>,
    /// Byte span strictly inside `(...)` of the entry parameter list.
    pub params_span: Range<usize>,
    pub span: Range<usize>,
    pub body_span: Range<usize>,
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

    /// Coordinate-space reference rectangle for a widget's `.at(...)` / `.size(...)` modifiers.
    /// Transparent wrapper buttons (without explicit `.at`/`.size`) and structural control-flow
    /// blocks (`IfBranch`, `ElseBranch`, `LoopBlock`) pass through their enclosing sized
    /// container's bounds.
    pub fn coord_reference_rect(&self, node_id: usize, canvas_size: (u32, u32)) -> [f32; 4] {
        let mut cur = self.nodes.get(node_id).and_then(|n| n.parent_id);
        while let Some(pid) = cur {
            let Some(p) = self.nodes.get(pid) else {
                break;
            };
            let is_transparent_wrapper = p.kind.is_control_flow()
                || (p.kind == UiWidgetKind::Button && p.position.is_none() && p.size.is_none());
            if !is_transparent_wrapper {
                return p.resolved_rect;
            }
            cur = p.parent_id;
        }
        [0.0, 0.0, canvas_size.0.max(1) as f32, canvas_size.1.max(1) as f32]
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
    let cw = canvas_size.0.max(1) as f32;
    let ch = canvas_size.1.max(1) as f32;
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
        cw,
        ch,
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
                ctx.walk_block(body, None, 0, [0.0, 0.0, cw, ch]);
                break;
            }
        }
    }
    if !found_entry {
        for stmt in &parsed.statements {
            ctx.walk_stmt(stmt, None, 0, [0.0, 0.0, cw, ch]);
        }
    }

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

fn extract_close_return_type(source: &str, ty: &TypeExpr) -> Option<String> {
    match &ty.kind {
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
                exported,
                name,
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
                        span: p.span.range(),
                    })
                    .collect();

                if *exported && return_type.as_ref().is_some_and(hiraku_ui::is_ui_node_type) {
                    let close_return_type = parameters
                        .iter()
                        .find(|p| p.name == "close")
                        .and_then(|p| p.ty.as_ref())
                        .and_then(|t| extract_close_return_type(source, t));
                    let params_span = find_fn_params_span(source, *span, body.span);
                    outline.entries.push(UiEntryPointDecl {
                        name: name.clone(),
                        params,
                        close_return_type,
                        params_span,
                        span: span.range(),
                        body_span: body.span.range(),
                    });
                } else {
                    outline.helpers.push(UiHelperFnDecl {
                        exported: *exported,
                        name: name.clone(),
                        params,
                        return_type_raw: return_type
                            .as_ref()
                            .map(|t| slice_span(source, t.span).trim().to_string()),
                        span: span.range(),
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
    cw: f32,
    ch: f32,
    nodes: Vec<UiWidgetNode>,
    root_ids: Vec<usize>,
}

impl<'a> ParseCtx<'a> {
    fn slice(&self, span: Span) -> &'a str {
        self.source.get(span.range()).unwrap_or("")
    }

    fn walk_block(
        &mut self,
        block: &'a Block,
        parent: Option<usize>,
        depth: usize,
        parent_rect: [f32; 4],
    ) {
        for stmt in &block.statements {
            self.walk_stmt(stmt, parent, depth, parent_rect);
        }
    }

    fn walk_stmt(
        &mut self,
        stmt: &'a Stmt,
        parent: Option<usize>,
        depth: usize,
        parent_rect: [f32; 4],
    ) {
        match stmt {
            Stmt::Expr(expr) => {
                self.walk_expr(expr, parent, depth, parent_rect);
            }
            Stmt::Let { value, .. }
            | Stmt::Assign { value, .. }
            | Stmt::Global { value: Some(value), .. }
            | Stmt::Return { value: Some(value), .. } => {
                // A conditional computing a label is part of the value editor.
                // Only surface a branch here when it builds actual widgets.
                if !matches!(value.kind, ExprKind::If { .. }) || expr_contains_widget(value) {
                    self.walk_expr(value, parent, depth, parent_rect);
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
                    parent_rect,
                );
                // Show a 1-iteration preview of loop body children on the visual canvas.
                self.walk_block(body, Some(loop_id), depth + 1, parent_rect);
                self.shrink_wrap_to_children(loop_id, parent_rect);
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
        parent_rect: [f32; 4],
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
            position: None,
            size: None,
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
            gap: 0.0,
            padding: 0.0,
            centered: false,
            on_click_raw: None,
            on_click_span: None,
            on_click_call_span: None,
            modifiers: Vec::new(),
            helper_art: None,
            resolved_rect: [
                parent_rect[0],
                parent_rect[1],
                parent_rect[2].min(360.0).max(80.0),
                96.0,
            ],
            children: Vec::new(),
        });
        if let Some(pid) = parent {
            self.nodes[pid].children.push(id);
        } else {
            self.root_ids.push(id);
        }
        id
    }

    fn shrink_wrap_to_children(&mut self, id: usize, fallback_parent_rect: [f32; 4]) {
        if self.nodes[id].children.is_empty() {
            self.nodes[id].resolved_rect = [
                fallback_parent_rect[0],
                fallback_parent_rect[1],
                fallback_parent_rect[2].min(360.0).max(80.0),
                72.0,
            ];
            return;
        }
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for &cid in &self.nodes[id].children {
            let cr = self.nodes[cid].resolved_rect;
            min_x = min_x.min(cr[0]);
            min_y = min_y.min(cr[1]);
            max_x = max_x.max(cr[0] + cr[2]);
            max_y = max_y.max(cr[1] + cr[3]);
        }
        if min_x.is_finite() && min_y.is_finite() && max_x > min_x && max_y > min_y {
            self.nodes[id].resolved_rect = [min_x, min_y, max_x - min_x, max_y - min_y];
        }
    }

    fn walk_expr(
        &mut self,
        expr: &'a Expr,
        parent: Option<usize>,
        depth: usize,
        parent_rect: [f32; 4],
    ) {
        if let Some(chain) = unwrap_widget_chain(expr) {
            // Special wrapper calls like `advController(canvas { ... })` or `languageFont(text(...))`
            if is_passthrough_wrapper(&chain.callee_name) && chain.root_args.len() == 1 {
                let inner_expr = &chain.root_args[0].value;
                if let Some(mut inner_chain) = unwrap_widget_chain(inner_expr) {
                    inner_chain.outer_span = expr.span;
                    inner_chain.modifiers.extend(chain.modifiers);
                    self.emit_widget_chain(inner_chain, parent, depth, parent_rect);
                    return;
                }
                self.walk_expr(inner_expr, parent, depth, parent_rect);
                return;
            }

            if is_recognized_widget(&chain.callee_name) {
                self.emit_widget_chain(chain, parent, depth, parent_rect);
                return;
            }

            // Recurse into trailing block / arguments of unknown wrapper calls (e.g. custom helpers)
            if let Some(tb) = chain.trailing_block {
                self.walk_block(tb, parent, depth, parent_rect);
            }
            for arg in chain.root_args {
                self.walk_expr(&arg.value, parent, depth, parent_rect);
            }
            return;
        }

        match &expr.kind {
            ExprKind::If {
                condition,
                then_block,
                else_block,
            } => {
                // Outside a widget container (top-level setup before `canvas`), only surface `if`
                // blocks if they actually construct UI widgets (skipping pure logic like
                // `if start < 0 { start = 0 }`). Inside a UI container, always surface structural
                // `IfBranch`/`ElseBranch` nodes so they can be selected and edited.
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
                    parent_rect,
                );
                self.walk_block(then_block, Some(if_id), depth + 1, parent_rect);
                self.shrink_wrap_to_children(if_id, parent_rect);

                if let Some(eb) = else_block {
                    let else_start = find_else_keyword_start(self.source, then_block.span.end, eb.span.start);
                    let else_id = self.push_control_node(
                        UiWidgetKind::ElseBranch,
                        "else",
                        None,
                        None,
                        else_start..eb.span.end,
                        Some(eb.span.range()),
                        parent,
                        depth,
                        parent_rect,
                    );
                    self.walk_block(eb, Some(else_id), depth + 1, parent_rect);
                    self.shrink_wrap_to_children(else_id, parent_rect);
                }
            }
            ExprKind::Block(b) => self.walk_block(b, parent, depth, parent_rect),
            ExprKind::Lambda { body, .. } => self.walk_block(body, parent, depth, parent_rect),
            _ => {}
        }
    }

    fn emit_widget_chain(
        &mut self,
        chain: WidgetChain<'a>,
        parent: Option<usize>,
        depth: usize,
        parent_rect: [f32; 4],
    ) {
        let kind = match chain.callee_name.as_str() {
            "canvas" | "screen" => UiWidgetKind::Canvas,
            "column" => UiWidgetKind::Column,
            "row" => UiWidgetKind::Row,
            "image" | "art" => UiWidgetKind::Image,
            "text" => UiWidgetKind::Text,
            "button" => UiWidgetKind::Button,
            "choiceOptions" => UiWidgetKind::ChoiceOptions,
            "slider" => UiWidgetKind::Slider,
            "toggle" => UiWidgetKind::Toggle,
            "checkbox" => UiWidgetKind::Checkbox,
            "textInput" => UiWidgetKind::TextInput,
            "scroll" | "scrollable" => UiWidgetKind::Scroll,
            "progress" => UiWidgetKind::Progress,
            "spacer" => UiWidgetKind::Spacer,
            _ => UiWidgetKind::Custom,
        };

        let mut position: Option<UiPairProp> = None;
        let mut size: Option<UiPairProp> = None;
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
        let mut gap: f32 = 0.0;
        let mut padding: f32 = 0.0;
        let mut centered: bool = false;
        let mut on_click_raw: Option<String> = None;
        let mut on_click_span: Option<Range<usize>> = None;
        let mut on_click_call_span: Option<Range<usize>> = None;
        let mut modifiers: Vec<UiModifier> = Vec::with_capacity(chain.modifiers.len());
        let mut helper_art: Option<UiHelperArtSpans> = None;

        let mut content_raw: Option<String> = None;
        let mut content_literal: Option<String> = None;
        let mut content_span: Option<Range<usize>> = None;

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
            position = Some(UiPairProp {
                unit: UiCoordUnit::Abs,
                a: x,
                b: y,
                call_span: chain.root_args[1].span.start..chain.root_args[2].span.end,
                arg_span: chain.root_args[1].span.start..chain.root_args[2].span.end,
            });
            size = Some(UiPairProp {
                unit: UiCoordUnit::Abs,
                a: w,
                b: h,
                call_span: chain.root_args[3].span.start..chain.root_args[4].span.end,
                arg_span: chain.root_args[3].span.start..chain.root_args[4].span.end,
            });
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

        for m in &chain.modifiers {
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
                "at" if !m.args.is_empty() => {
                    if let Some((unit, a, b)) = parse_coord_expr(&m.args[0].value) {
                        position = Some(UiPairProp {
                            unit,
                            a,
                            b,
                            call_span,
                            arg_span: m.args[0].value.span.range(),
                        });
                    }
                }
                "size" if !m.args.is_empty() => {
                    if let Some((unit, a, b)) = parse_coord_expr(&m.args[0].value) {
                        size = Some(UiPairProp {
                            unit,
                            a,
                            b,
                            call_span,
                            arg_span: m.args[0].value.span.range(),
                        });
                    }
                }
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
                "background" if !m.args.is_empty() => {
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
                "gap" if !m.args.is_empty() => {
                    if let Some(g) = eval_f32(&m.args[0].value) {
                        gap = g.max(0.0);
                    }
                }
                "padding" if !m.args.is_empty() => {
                    if let Some(p) = eval_f32(&m.args[0].value) {
                        padding = p.max(0.0);
                    }
                }
                "centered" => {
                    centered = true;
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

        // Compute logical canvas rectangle `[x, y, w, h]`.
        let (lx, ly) = match &position {
            Some(p) => match p.unit {
                UiCoordUnit::Abs => (parent_rect[0] + p.a, parent_rect[1] + p.b),
                UiCoordUnit::Rel => (
                    parent_rect[0] + parent_rect[2] * (p.a / 100.0),
                    parent_rect[1] + parent_rect[3] * (p.b / 100.0),
                ),
            },
            None => (parent_rect[0], parent_rect[1]),
        };
        let (lw, lh) = match &size {
            Some(s) => match s.unit {
                UiCoordUnit::Abs => (s.a.max(8.0), s.b.max(8.0)),
                UiCoordUnit::Rel => (
                    (parent_rect[2] * (s.a / 100.0)).max(8.0),
                    (parent_rect[3] * (s.b / 100.0)).max(8.0),
                ),
            },
            None => match kind {
                UiWidgetKind::Canvas => (self.cw, self.ch),
                UiWidgetKind::Column | UiWidgetKind::Row | UiWidgetKind::Scroll => {
                    (parent_rect[2], parent_rect[3])
                }
                UiWidgetKind::Text => {
                    let fs = font_size.as_ref().map_or(36.0, |f| f.value);
                    ((parent_rect[2] * 0.6).clamp(180.0, self.cw), (fs * 1.5).max(36.0))
                }
                UiWidgetKind::Button => (280.0, 84.0),
                UiWidgetKind::Image => (240.0, 160.0),
                UiWidgetKind::Slider => (360.0, 40.0),
                UiWidgetKind::Progress => (360.0, 24.0),
                UiWidgetKind::Toggle => (120.0, 48.0),
                UiWidgetKind::Checkbox => (36.0, 36.0),
                UiWidgetKind::TextInput => (420.0, 56.0),
                UiWidgetKind::Spacer => (40.0, 40.0),
                _ => (320.0, 80.0),
            },
        };
        let resolved_rect = [lx, ly, lw, lh];

        let has_position = position.is_some();
        let has_size = size.is_some();
        let head_arg_count = chain.root_args.len();
        let body_stmt_count = chain
            .trailing_block
            .map_or(0, |b| b.statements.len());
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
            position,
            size,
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
            gap,
            padding,
            centered,
            on_click_raw,
            on_click_span,
            on_click_call_span,
            modifiers,
            helper_art,
            resolved_rect,
            children: Vec::new(),
        });

        if let Some(pid) = parent {
            self.nodes[pid].children.push(id);
        } else {
            self.root_ids.push(id);
        }

        let is_unsized_button_wrapper =
            kind == UiWidgetKind::Button && !has_size && chain.trailing_block.is_some();
        let child_parent_rect = if is_unsized_button_wrapper {
            if !has_position {
                parent_rect
            } else {
                [lx, ly, parent_rect[2], parent_rect[3]]
            }
        } else if padding > 0.0 {
            [
                resolved_rect[0] + padding,
                resolved_rect[1] + padding,
                (resolved_rect[2] - padding * 2.0).max(8.0),
                (resolved_rect[3] - padding * 2.0).max(8.0),
            ]
        } else {
            resolved_rect
        };

        if let Some(tb) = chain.trailing_block {
            self.walk_block(tb, Some(id), depth + 1, child_parent_rect);
            // Shrink-wrap unsized button wrappers (e.g. `button { image(...).at(.rel(...)) }`)
            // to the union bounding box of their laid-out children.
            if is_unsized_button_wrapper && !self.nodes[id].children.is_empty() {
                let mut min_x = f32::INFINITY;
                let mut min_y = f32::INFINITY;
                let mut max_x = f32::NEG_INFINITY;
                let mut max_y = f32::NEG_INFINITY;
                for &cid in &self.nodes[id].children {
                    let cr = self.nodes[cid].resolved_rect;
                    min_x = min_x.min(cr[0]);
                    min_y = min_y.min(cr[1]);
                    max_x = max_x.max(cr[0] + cr[2]);
                    max_y = max_y.max(cr[1] + cr[3]);
                }
                if min_x.is_finite() && min_y.is_finite() && max_x > min_x && max_y > min_y {
                    self.nodes[id].resolved_rect = [min_x, min_y, max_x - min_x, max_y - min_y];
                }
            }
        } else if kind == UiWidgetKind::ChoiceOptions {
            for arg in chain.root_args {
                if let ExprKind::Lambda { body, .. } = &arg.value.kind {
                    self.walk_block(body, Some(id), depth + 1, child_parent_rect);
                }
            }
            if !self.nodes[id].children.is_empty() {
                let first_rect = self.nodes[self.nodes[id].children[0]].resolved_rect;
                self.nodes[id].resolved_rect[2] =
                    self.nodes[id].resolved_rect[2].max(first_rect[2]);
                self.nodes[id].resolved_rect[3] =
                    self.nodes[id].resolved_rect[3].max(first_rect[3]);
            }
        }
        if chain.trailing_block.is_some() || kind == UiWidgetKind::ChoiceOptions {
            // Flow-stack direct children inside Column / Row / ChoiceOptions when they omit explicit `.at(...)`.
            if matches!(kind, UiWidgetKind::Column | UiWidgetKind::Row | UiWidgetKind::ChoiceOptions)
            {
                let child_ids = self.nodes[id].children.clone();
                let mut cursor_x = child_parent_rect[0];
                let mut cursor_y = child_parent_rect[1];
                let is_row = kind == UiWidgetKind::Row;
                for cid in child_ids {
                    if self.nodes[cid].position.is_some() {
                        continue;
                    }
                    let old = self.nodes[cid].resolved_rect;
                    let dx = cursor_x - old[0];
                    let dy = cursor_y - old[1];
                    if dx.abs() > 0.01 || dy.abs() > 0.01 {
                        offset_subtree(&mut self.nodes, cid, dx, dy);
                    }
                    if is_row {
                        cursor_x += old[2] + gap;
                    } else {
                        cursor_y += old[3] + gap;
                    }
                }
            }
        }
    }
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
            Stmt::While { body, .. } => {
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
        ExprKind::If { then_block, else_block, .. } => {
            block_contains_widgets(then_block) || else_block.as_ref().is_some_and(block_contains_widgets)
        }
        ExprKind::Block(b) | ExprKind::Lambda { body: b, .. } => block_contains_widgets(b),
        _ => false,
    }
}

fn extract_first_image_literal(block: &Block) -> Option<String> {
    for stmt in &block.statements {
        match stmt {
            Stmt::Expr(e) | Stmt::Return { value: Some(e), .. } => {
                if let ExprKind::If { then_block, else_block, .. } = &e.kind {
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

fn offset_subtree(nodes: &mut [UiWidgetNode], id: usize, dx: f32, dy: f32) {
    nodes[id].resolved_rect[0] += dx;
    nodes[id].resolved_rect[1] += dy;
    let children = nodes[id].children.clone();
    for cid in children {
        offset_subtree(nodes, cid, dx, dy);
    }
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

fn parse_coord_expr(expr: &Expr) -> Option<(UiCoordUnit, f32, f32)> {
    if let ExprKind::Call {
        callee, arguments, ..
    } = &expr.kind
        && let ExprKind::Symbol(sym) = &callee.kind
        && arguments.len() >= 2
    {
        let unit = match sym.as_str() {
            "abs" => UiCoordUnit::Abs,
            "rel" => UiCoordUnit::Rel,
            _ => return None,
        };
        let a = eval_f32(&arguments[0].value)?;
        let b = eval_f32(&arguments[1].value)?;
        return Some((unit, a, b));
    }
    None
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

fn format_param_list(params: &[(String, Option<String>)]) -> String {
    params
        .iter()
        .map(|(name, ty)| match ty {
            Some(t) if !t.trim().is_empty() => format!("{name}: {}", t.trim()),
            _ => name.clone(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Add or update a typed parameter on an exported UI entry point (e.g. `page: Int`).
/// Keeps `close: Fn(...) -> Unit` as the trailing parameter if present.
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
    let ty_opt = (!ty.is_empty()).then(|| ty.to_string());

    let mut params: Vec<(String, Option<String>)> = entry
        .params
        .iter()
        .map(|p| (p.name.clone(), p.ty_raw.clone()))
        .collect();

    if let Some(existing) = params.iter_mut().find(|(n, _)| n == name) {
        existing.1 = ty_opt;
    } else if let Some(close_idx) = params.iter().position(|(n, _)| n == "close") {
        params.insert(close_idx, (name.to_string(), ty_opt));
    } else {
        params.push((name.to_string(), ty_opt));
    }

    let formatted = format_param_list(&params);
    apply_span_replacements(source, vec![(entry.params_span.clone(), formatted)])
}

/// Remove a parameter by name from an exported UI entry point.
pub fn remove_entry_param(source: &str, entry: &UiEntryPointDecl, param_name: &str) -> String {
    let params: Vec<(String, Option<String>)> = entry
        .params
        .iter()
        .filter(|p| p.name != param_name)
        .map(|p| (p.name.clone(), p.ty_raw.clone()))
        .collect();
    if params.len() == entry.params.len() {
        return source.to_string();
    }
    let formatted = format_param_list(&params);
    apply_span_replacements(source, vec![(entry.params_span.clone(), formatted)])
}

/// Set or remove the modal `close: Fn(T) -> Unit` callback parameter on an exported UI entry point.
///
/// - `None`: non-modal screen (removes `close` parameter).
/// - `Some("")` or `Some("Unit")`: `close: Fn() -> Unit`.
/// - `Some(ty)`: `close: Fn(<ty>) -> Unit`.
pub fn set_entry_close_callback(
    source: &str,
    entry: &UiEntryPointDecl,
    close_result_type: Option<&str>,
) -> String {
    let mut params: Vec<(String, Option<String>)> = entry
        .params
        .iter()
        .filter(|p| p.name != "close")
        .map(|p| (p.name.clone(), p.ty_raw.clone()))
        .collect();

    if let Some(raw_ty) = close_result_type {
        let trimmed = raw_ty.trim();
        let fn_ty = if trimmed.is_empty() || trimmed == "Unit" || trimmed == "()" {
            "Fn() -> Unit".to_string()
        } else {
            format!("Fn({trimmed}) -> Unit")
        };
        params.push(("close".to_string(), Some(fn_ty)));
    }

    let formatted = format_param_list(&params);
    apply_span_replacements(source, vec![(entry.params_span.clone(), formatted)])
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

/// Losslessly update an existing top-level helper function in place.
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
    let span = expand_decl_span_start(source, helper.span.clone());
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

/// Losslessly update a widget's position and size in `.ui.hks` source, preserving `.abs` vs `.rel`
/// units and `art(asset, x, y, w, h)` helper calls when present.
pub fn update_widget_rect(
    source: &str,
    node: &UiWidgetNode,
    parent_rect: [f32; 4],
    new_x: f32,
    new_y: f32,
    new_w: f32,
    new_h: f32,
) -> String {
    if node.kind.is_control_flow() {
        return source.to_string();
    }
    let rel_x = new_x - parent_rect[0];
    let rel_y = new_y - parent_rect[1];
    let clamped_w = new_w.max(8.0);
    let clamped_h = new_h.max(8.0);

    if let Some(art) = &node.helper_art {
        return apply_span_replacements(
            source,
            vec![
                (art.x_span.clone(), format_coord_num(rel_x)),
                (art.y_span.clone(), format_coord_num(rel_y)),
                (art.w_span.clone(), format_coord_num(clamped_w)),
                (art.h_span.clone(), format_coord_num(clamped_h)),
            ],
        );
    }

    let mut edits: Vec<(Range<usize>, String)> = Vec::new();
    let mut append_suffix = String::new();

    if let Some(pos) = &node.position {
        let rep = match pos.unit {
            UiCoordUnit::Abs => format!(
                ".abs({}, {})",
                format_coord_num(rel_x),
                format_coord_num(rel_y)
            ),
            UiCoordUnit::Rel => {
                let px = if parent_rect[2] > 1.0 {
                    rel_x / parent_rect[2] * 100.0
                } else {
                    0.0
                };
                let py = if parent_rect[3] > 1.0 {
                    rel_y / parent_rect[3] * 100.0
                } else {
                    0.0
                };
                format!(".rel({px:.3}, {py:.3})")
            }
        };
        edits.push((pos.arg_span.clone(), rep));
    } else if (new_x - node.resolved_rect[0]).abs() > 0.5
        || (new_y - node.resolved_rect[1]).abs() > 0.5
    {
        append_suffix.push_str(&format!(
            ".at(.abs({}, {}))",
            format_coord_num(rel_x),
            format_coord_num(rel_y)
        ));
    }

    if let Some(sz) = &node.size {
        let rep = match sz.unit {
            UiCoordUnit::Abs => format!(
                ".abs({}, {})",
                format_coord_num(clamped_w),
                format_coord_num(clamped_h)
            ),
            UiCoordUnit::Rel => {
                let pw = if parent_rect[2] > 1.0 {
                    clamped_w / parent_rect[2] * 100.0
                } else {
                    10.0
                };
                let ph = if parent_rect[3] > 1.0 {
                    clamped_h / parent_rect[3] * 100.0
                } else {
                    10.0
                };
                format!(".rel({pw:.3}, {ph:.3})")
            }
        };
        edits.push((sz.arg_span.clone(), rep));
    } else {
        append_suffix.push_str(&format!(
            ".size(.abs({}, {}))",
            format_coord_num(clamped_w),
            format_coord_num(clamped_h)
        ));
    }

    if !append_suffix.is_empty() {
        edits.push((node.expr_span.end..node.expr_span.end, append_suffix));
    }

    apply_span_replacements(source, edits)
}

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
    let snippet = match kind {
        UiInsertWidgetKind::Image => {
            let img_asset = default_texture.unwrap_or("bg/placeholder");
            format!("{indent}image(\"{img_asset}\").at(.abs({cx}, {cy})).size(.abs(480, 270))\n")
        }
        UiInsertWidgetKind::Text => {
            format!(
                "{indent}text(\"New Label\").at(.abs({cx}, {cy})).size(.abs(520, 72)).fontSize(42).color(1, 1, 1, 1)\n"
            )
        }
        UiInsertWidgetKind::Button => {
            format!(
                "{indent}button {{ text(\"Button\").fontSize(36).color(1, 1, 1, 1) }}.at(.abs({cx}, {cy})).size(.abs(320, 88)).onClick {{ () }}\n"
            )
        }
        UiInsertWidgetKind::ImageButton => {
            let btn_asset = default_texture.unwrap_or("ui/button");
            format!(
                "{indent}button {{ spacer() }}.at(.abs({cx}, {cy})).size(.abs(260, 84)).buttonImage(\"{btn_asset}\").hoveredButtonImage(\"{btn_asset}\").onClick {{ () }}\n"
            )
        }
        UiInsertWidgetKind::Column => {
            format!("{indent}column {{\n{indent}}}.at(.abs({cx}, {cy})).size(.abs(420, 300)).gap(12)\n")
        }
        UiInsertWidgetKind::Row => {
            format!("{indent}row {{\n{indent}}}.at(.abs({cx}, {cy})).size(.abs(600, 100)).gap(16)\n")
        }
        UiInsertWidgetKind::Slider => {
            format!(
                "{indent}slider(0.5, 0.0, 1.0).at(.abs({cx}, {cy})).size(.abs(360, 40)).onChange {{ v: Float -> () }}\n"
            )
        }
        UiInsertWidgetKind::Toggle => {
            format!(
                "{indent}toggle(false) {{ image(\"{asset}\") }}.at(.abs({cx}, {cy})).size(.abs(120, 48)).onChange {{ v: Bool -> () }}\n"
            )
        }
        UiInsertWidgetKind::Checkbox => {
            format!(
                "{indent}checkbox(false).at(.abs({cx}, {cy})).size(.abs(36, 36)).onChange {{ v: Bool -> () }}\n"
            )
        }
        UiInsertWidgetKind::Scrollable => {
            format!(
                "{indent}scrollable {{\n{indent}    column {{\n{indent}        text(\"Scroll Item\").fontSize(28).color(1, 1, 1, 1)\n{indent}    }}.gap(12)\n{indent}}}.at(.abs({cx}, {cy})).size(.abs(640, 420))\n"
            )
        }
        UiInsertWidgetKind::Progress => {
            format!(
                "{indent}progress(0.5).range(0.0, 1.0).at(.abs({cx}, {cy})).size(.abs(360, 24))\n"
            )
        }
        UiInsertWidgetKind::TextInput => {
            format!(
                "{indent}textInput(\"\").placeholder(\"Enter text...\").at(.abs({cx}, {cy})).size(.abs(420, 56)).onChange {{ v: String -> () }}\n"
            )
        }
        UiInsertWidgetKind::Spacer => {
            format!("{indent}spacer().size(.abs(40, 40))\n")
        }
        UiInsertWidgetKind::ChoiceOptions => {
            format!(
                "{indent}choiceOptions {{ index: Int, label: String ->\n{indent}    button(index) {{ text(label).fontSize(32).color(1, 1, 1, 1) }}.size(.abs(720, 80)).overlay(0.14, 0.16, 0.22, 0.90)\n{indent}}}.gap(16).centered()\n"
            )
        }
        UiInsertWidgetKind::IfBlock => {
            format!(
                "{indent}if true {{\n{indent}    text(\"Conditional\").at(.abs({cx}, {cy})).size(.abs(360, 56)).fontSize(32).color(1, 1, 1, 1)\n{indent}}}\n"
            )
        }
        UiInsertWidgetKind::WhileLoop => {
            format!(
                "{indent}var loopIdx = 0\n{indent}while loopIdx < 3 {{\n{indent}    text(\"Row \" + loopIdx.toString()).fontSize(28).color(1, 1, 1, 1)\n{indent}    loopIdx = loopIdx + 1\n{indent}}}\n"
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
    let node = model.node(node_id)?;
    let parent_id = node.parent_id;
    let siblings: &[usize] = match parent_id {
        Some(pid) => &model.node(pid)?.children,
        None => &model.root_ids,
    };
    let pos = siblings.iter().position(|&id| id == node_id)?;
    let target_pos = if move_up {
        pos.checked_sub(1)?
    } else {
        (pos + 1 < siblings.len()).then_some(pos + 1)?
    };
    let a = model.node(siblings[pos.min(target_pos)])?;
    let b = model.node(siblings[pos.max(target_pos)])?;
    let ra = full_widget_line_range(source, a);
    let rb = full_widget_line_range(source, b);
    if ra.end > rb.start {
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
    let reparsed = parse_ui_document_entry(
        &out,
        canvas_size,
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

/// Generate a clean, engine-validated custom UI screen starter scaled to `canvas_size`.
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
        "global fn view(close: Fn() -> Unit) -> UiNode {{\n\
         \x20   canvas {{\n\
         \x20       column {{\n\
         \x20           text(\"{clean_title}\").fontSize({}).color(1.0, 1.0, 1.0, 1.0)\n\
         \x20           button {{ text(\"Close\").fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.16, 0.20, 0.28, 0.92).onClick {{ close() }}\n\
         \x20       }}.at(.abs({}, {})).size(.abs({}, {})).gap({})\n\
         \x20   }}.overlay(0.03, 0.04, 0.07, 0.86).onBack {{ close() }}\n\
         }}\n",
        f(44.0),
        f(30.0),
        p(280.0),
        q(76.0),
        p(640.0),
        q(320.0),
        p(640.0),
        q(360.0),
        q(24.0),
    )
}

/// Generate a clean, engine-validated `.ui.hks` starter template scaled to `canvas_size`.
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
             \x20   canvas {{\n\
             \x20       column {{\n\
             \x20           text(dialogue.speaker).at(.abs({}, {})).size(.abs({}, {})).fontSize({}).color(0.95, 0.72, 0.82, 1.0).visible(dialogue.speaker != \"\")\n\
             \x20           text(dialogue.text).at(.abs({}, {})).size(.abs({}, {})).fontSize({}).color(1.0, 1.0, 1.0, 1.0)\n\
             \x20       }}.at(.abs({}, {})).size(.abs({}, {})).overlay(0.05, 0.06, 0.09, 0.84).visible(dialogue.visible)\n\
             \x20   }}\n\
             }}\n",
            p(64.0), q(24.0), p(640.0), q(64.0), f(40.0),
            p(64.0), q(96.0), p(1460.0), q(180.0), f(34.0),
            p(160.0), q(760.0), p(1600.0), q(280.0),
        ),
        UiScreenTemplate::Choice => format!(
            "global fn view() -> UiNode {{\n\
             \x20   canvas {{\n\
             \x20       column {{\n\
             \x20           text(choice.prompt).fontSize({}).color(1.0, 1.0, 1.0, 0.92)\n\
             \x20           choiceOptions {{ index: Int, label: String ->\n\
             \x20               button(index) {{\n\
             \x20                   text(label).fontSize({}).color(1.0, 1.0, 1.0, 1.0)\n\
             \x20               }}.size(.abs({}, {})).overlay(0.12, 0.14, 0.20, 0.90)\n\
             \x20           }}.gap({}).centered()\n\
             \x20       }}.at(.abs({}, {})).size(.abs({}, {})).gap({})\n\
             \x20   }}.overlay(0.0, 0.0, 0.0, 0.52)\n\
             }}\n",
            f(36.0), f(38.0), p(960.0), q(112.0), q(20.0),
            p(480.0), q(280.0), p(960.0), q(520.0), q(24.0),
        ),
        UiScreenTemplate::Title => format!(
            "global fn view(close: Fn(String) -> Unit) -> UiNode {{\n\
             \x20   canvas {{\n\
             \x20       text(\"Visual Novel Title\").at(.abs({}, {})).size(.abs({}, {})).fontSize({}).color(1.0, 1.0, 1.0, 1.0)\n\
             \x20       column {{\n\
             \x20           button {{\n\
             \x20               text(\"New Game\").fontSize({}).color(1.0, 1.0, 1.0, 1.0)\n\
             \x20           }}.size(.abs({}, {})).overlay(0.16, 0.20, 0.28, 0.90).onClick {{ close(\"newGame\") }}\n\
             \x20           button {{\n\
             \x20               text(\"Settings\").fontSize({}).color(0.92, 0.94, 0.98, 1.0)\n\
             \x20           }}.size(.abs({}, {})).overlay(0.12, 0.14, 0.20, 0.85).onClick {{ close(\"settings\") }}\n\
             \x20       }}.at(.abs({}, {})).size(.abs({}, {})).gap({})\n\
             \x20   }}.overlay(0.04, 0.05, 0.08, 0.92)\n\
             }}\n",
            p(180.0), q(180.0), p(1200.0), q(140.0), f(84.0),
            f(38.0), p(420.0), q(96.0),
            f(38.0), p(420.0), q(96.0),
            p(180.0), q(640.0), p(420.0), q(240.0), q(20.0),
        ),
        UiScreenTemplate::Menu => format!(
            "global fn view(close: Fn() -> Unit) -> UiNode {{\n\
             \x20   canvas {{\n\
             \x20       column {{\n\
             \x20           text(\"MENU\").fontSize({}).color(1.0, 1.0, 1.0, 1.0)\n\
             \x20           button {{ text(\"Resume\").fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.16, 0.20, 0.28, 0.92).onClick {{ close() }}\n\
             \x20           button {{ text(\"Save\").fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.12, 0.14, 0.20, 0.90).onClick {{ ui.open(.save) }}\n\
             \x20           button {{ text(\"Load\").fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.12, 0.14, 0.20, 0.90).onClick {{ ui.open(.load) }}\n\
             \x20           button {{ text(\"History\").fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.12, 0.14, 0.20, 0.90).enabled(input.history).onClick {{ if input.history {{ ui.open(.history) }}; () }}\n\
             \x20           button {{ text(\"Settings\").fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.12, 0.14, 0.20, 0.90).onClick {{ ui.open(.settings) }}\n\
             \x20           button {{ text(\"Return to Title\").fontSize({}).color(0.96, 0.72, 0.72, 1) }}.size(.abs({}, {})).overlay(0.24, 0.10, 0.12, 0.90).onClick {{ story.goto(@root.startup, .{{ reset: .session }}) }}\n\
             \x20       }}.at(.abs({}, {})).size(.abs({}, {})).gap({})\n\
             \x20   }}.overlay(0.0, 0.0, 0.0, 0.72).onBack {{ close() }}\n\
             }}\n",
            f(48.0),
            f(32.0), p(420.0), q(80.0),
            f(32.0), p(420.0), q(80.0),
            f(32.0), p(420.0), q(80.0),
            f(32.0), p(420.0), q(80.0),
            f(32.0), p(420.0), q(80.0),
            f(32.0), p(420.0), q(80.0),
            p(750.0), q(160.0), p(420.0), q(760.0), q(18.0),
        ),
        UiScreenTemplate::Save => format!(
            "fn slotLabel(slot: String, idx: Int) -> String {{\n\
             \x20   if storage.exists(slot) {{\n\
             \x20       let d = storage.details(slot)\n\
             \x20       if d.line != \"\" {{ return \"Slot \" + idx.toString() + \": \" + d.line }}\n\
             \x20       return \"Slot \" + idx.toString() + \": Saved\"\n\
             \x20   }}\n\
             \x20   \"Slot \" + idx.toString() + \" — Empty\"\n\
             }}\n\n\
             global fn view(close: Fn() -> Unit) -> UiNode {{\n\
             \x20   canvas {{\n\
             \x20       column {{\n\
             \x20           text(\"SAVE DATA\").fontSize({}).color(1.0, 1.0, 1.0, 1.0)\n\
             \x20           button {{ text(slotLabel(\"slot_1\", 1)).fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.14, 0.16, 0.22, 0.92).onClick {{ storage.save(\"slot_1\") }}\n\
             \x20           button {{ text(slotLabel(\"slot_2\", 2)).fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.14, 0.16, 0.22, 0.92).onClick {{ storage.save(\"slot_2\") }}\n\
             \x20           button {{ text(slotLabel(\"slot_3\", 3)).fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.14, 0.16, 0.22, 0.92).onClick {{ storage.save(\"slot_3\") }}\n\
             \x20           button {{ text(slotLabel(\"slot_4\", 4)).fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.14, 0.16, 0.22, 0.92).onClick {{ storage.save(\"slot_4\") }}\n\
             \x20           button {{ text(\"Back\").fontSize({}).color(0.92, 0.94, 0.98, 1) }}.size(.abs({}, {})).overlay(0.18, 0.12, 0.14, 0.90).onClick {{ close() }}\n\
             \x20       }}.at(.abs({}, {})).size(.abs({}, {})).gap({})\n\
             \x20   }}.overlay(0.03, 0.04, 0.07, 0.88).onBack {{ close() }}\n\
             }}\n",
            f(48.0),
            f(30.0), p(1200.0), q(110.0),
            f(30.0), p(1200.0), q(110.0),
            f(30.0), p(1200.0), q(110.0),
            f(30.0), p(1200.0), q(110.0),
            f(30.0), p(320.0), q(76.0),
            p(360.0), q(120.0), p(1200.0), q(820.0), q(20.0),
        ),
        UiScreenTemplate::Load => format!(
            "fn slotLabel(slot: String, idx: Int) -> String {{\n\
             \x20   if storage.exists(slot) {{\n\
             \x20       let d = storage.details(slot)\n\
             \x20       if d.line != \"\" {{ return \"Slot \" + idx.toString() + \": \" + d.line }}\n\
             \x20       return \"Slot \" + idx.toString() + \": Saved\"\n\
             \x20   }}\n\
             \x20   \"Slot \" + idx.toString() + \" — Empty\"\n\
             }}\n\n\
             global fn view(close: Fn() -> Unit) -> UiNode {{\n\
             \x20   canvas {{\n\
             \x20       column {{\n\
             \x20           text(\"LOAD DATA\").fontSize({}).color(1.0, 1.0, 1.0, 1.0)\n\
             \x20           button {{ text(slotLabel(\"slot_1\", 1)).fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.14, 0.16, 0.22, 0.92).enabled(storage.exists(\"slot_1\")).onClick {{ storage.load(\"slot_1\") }}\n\
             \x20           button {{ text(slotLabel(\"slot_2\", 2)).fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.14, 0.16, 0.22, 0.92).enabled(storage.exists(\"slot_2\")).onClick {{ storage.load(\"slot_2\") }}\n\
             \x20           button {{ text(slotLabel(\"slot_3\", 3)).fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.14, 0.16, 0.22, 0.92).enabled(storage.exists(\"slot_3\")).onClick {{ storage.load(\"slot_3\") }}\n\
             \x20           button {{ text(slotLabel(\"slot_4\", 4)).fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.14, 0.16, 0.22, 0.92).enabled(storage.exists(\"slot_4\")).onClick {{ storage.load(\"slot_4\") }}\n\
             \x20           button {{ text(\"Back\").fontSize({}).color(0.92, 0.94, 0.98, 1) }}.size(.abs({}, {})).overlay(0.18, 0.12, 0.14, 0.90).onClick {{ close() }}\n\
             \x20       }}.at(.abs({}, {})).size(.abs({}, {})).gap({})\n\
             \x20   }}.overlay(0.03, 0.04, 0.07, 0.88).onBack {{ close() }}\n\
             }}\n",
            f(48.0),
            f(30.0), p(1200.0), q(110.0),
            f(30.0), p(1200.0), q(110.0),
            f(30.0), p(1200.0), q(110.0),
            f(30.0), p(1200.0), q(110.0),
            f(30.0), p(320.0), q(76.0),
            p(360.0), q(120.0), p(1200.0), q(820.0), q(20.0),
        ),
        UiScreenTemplate::History => format!(
            "global fn view(close: Fn() -> Unit) -> UiNode {{\n\
             \x20   let entries = history.entries\n\
             \x20   let total = count(entries)\n\
             \x20   var start = total - 5\n\
             \x20   if start < 0 {{ start = 0 }}\n\
             \x20   canvas {{\n\
             \x20       column {{\n\
             \x20           text(\"BACKLOG\").fontSize({}).color(1.0, 1.0, 1.0, 1.0)\n\
             \x20           var i = start\n\
             \x20           while i < total {{\n\
             \x20               let e = item(entries, i)\n\
             \x20               column {{\n\
             \x20                   text(e.speaker).fontSize({}).color(0.95, 0.76, 0.86, 1.0).visible(e.speaker != \"\")\n\
             \x20                   text(e.text).fontSize({}).color(1.0, 1.0, 1.0, 1.0)\n\
             \x20               }}.size(.abs({}, {})).overlay(0.10, 0.12, 0.18, 0.86)\n\
             \x20               i = i + 1\n\
             \x20           }}\n\
             \x20           button {{ text(\"Close\").fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.18, 0.14, 0.22, 0.92).onClick {{ close() }}\n\
             \x20       }}.at(.abs({}, {})).size(.abs({}, {})).gap({})\n\
             \x20   }}.overlay(0.03, 0.04, 0.07, 0.90).onBack {{ close() }}\n\
             }}\n",
            f(48.0), f(28.0), f(30.0), p(1400.0), q(116.0),
            f(30.0), p(280.0), q(74.0),
            p(260.0), q(90.0), p(1400.0), q(880.0), q(16.0),
        ),
        UiScreenTemplate::Settings => format!(
            "global fn view(close: Fn() -> Unit) -> UiNode {{\n\
             \x20   canvas {{\n\
             \x20       column {{\n\
             \x20           text(\"SETTINGS\").fontSize({}).color(1.0, 1.0, 1.0, 1.0)\n\
             \x20           row {{\n\
             \x20               text(\"BGM Volume\").size(.abs({}, {})).fontSize({}).color(1, 1, 1, 1)\n\
             \x20               button {{ text(\"Mute\").fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.14, 0.16, 0.22, 0.92).onClick {{ audio.setBgmVolume(0.0) }}\n\
             \x20               button {{ text(\"50%\").fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.14, 0.16, 0.22, 0.92).onClick {{ audio.setBgmVolume(0.5) }}\n\
             \x20               button {{ text(\"100%\").fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.14, 0.16, 0.22, 0.92).onClick {{ audio.setBgmVolume(1.0) }}\n\
             \x20           }}.size(.abs({}, {})).gap({})\n\
             \x20           row {{\n\
             \x20               text(\"SFX Volume\").size(.abs({}, {})).fontSize({}).color(1, 1, 1, 1)\n\
             \x20               button {{ text(\"Mute\").fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.14, 0.16, 0.22, 0.92).onClick {{ audio.setSfxVolume(0.0) }}\n\
             \x20               button {{ text(\"50%\").fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.14, 0.16, 0.22, 0.92).onClick {{ audio.setSfxVolume(0.5) }}\n\
             \x20               button {{ text(\"100%\").fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.14, 0.16, 0.22, 0.92).onClick {{ audio.setSfxVolume(1.0) }}\n\
             \x20           }}.size(.abs({}, {})).gap({})\n\
             \x20           button {{ text(\"Close\").fontSize({}).color(1, 1, 1, 1) }}.size(.abs({}, {})).overlay(0.18, 0.14, 0.22, 0.92).onClick {{ close() }}\n\
             \x20       }}.at(.abs({}, {})).size(.abs({}, {})).gap({})\n\
             \x20   }}.overlay(0.03, 0.04, 0.07, 0.90).onBack {{ close() }}\n\
             }}\n",
            f(48.0),
            p(340.0), q(76.0), f(32.0),
            f(28.0), p(180.0), q(76.0), f(28.0), p(180.0), q(76.0), f(28.0), p(180.0), q(76.0),
            p(1000.0), q(84.0), p(16.0),
            p(340.0), q(76.0), f(32.0),
            f(28.0), p(180.0), q(76.0), f(28.0), p(180.0), q(76.0), f(28.0), p(180.0), q(76.0),
            p(1000.0), q(84.0), p(16.0),
            f(30.0), p(280.0), q(76.0),
            p(460.0), q(200.0), p(1000.0), q(560.0), q(28.0),
        ),
        UiScreenTemplate::Overlay => format!(
            "global fn view() -> UiNode {{\n\
             \x20   canvas {{\n\
             \x20       text(\"HUD Overlay\").at(.abs({}, {})).size(.abs({}, {})).fontSize({}).color(1.0, 1.0, 1.0, 1.0)\n\
             \x20   }}\n\
             }}\n",
            p(64.0), q(48.0), p(480.0), q(72.0), f(36.0),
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
        && matches!(call_path(callee).as_deref(), Some("close" | "ui.close"))
        && arguments.len() <= 1
        && arguments.iter().all(|a| a.label.is_none())
    {
        let result = arguments
            .first()
            .map(|a| parse_value(&wrapper, &a.value, Some(&ctx)));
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
/// `close(true)`, `activeTab = 2`, etc.).
pub fn render_ui_callback_action(action: &UiCallbackAction) -> String {
    match action {
        UiCallbackAction::None => "()".into(),
        UiCallbackAction::CloseModal { result: None } => "close()".into(),
        UiCallbackAction::CloseModal { result: Some(val) } => format!("close({})", val.to_hks()),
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
    fn parses_abs_and_rel_ui_scripts_and_applies_lossless_edits() {
        let src = ui_screen_template(UiScreenTemplate::Dialogue, (2560, 1440));
        let diags = hiraku_engine::authoring::check_ui_source("ui/dialogue.hks", &src);
        assert!(diags.is_empty(), "dialogue template must compile cleanly: {diags:?}");

        let model = parse_ui_document(&src, (2560, 1440));
        assert!(model.parse_error.is_none());
        assert!(
            model.nodes.len() >= 4,
            "expected canvas + column + 2 texts, got {}",
            model.nodes.len()
        );

        let speaker = model
            .nodes
            .iter()
            .find(|n| {
                n.kind == UiWidgetKind::Text
                    && n.content_raw.as_deref() == Some("dialogue.speaker")
            })
            .expect("speaker text widget");
        let parent_rect = model.nodes[speaker.parent_id.unwrap()].resolved_rect;
        let updated = update_widget_rect(
            &src,
            speaker,
            parent_rect,
            parent_rect[0] + 120.0,
            parent_rect[1] + 40.0,
            720.0,
            88.0,
        );
        assert!(updated.contains(".abs(120, 40)"));
        assert!(updated.contains(".abs(720, 88)"));
        let diags2 = hiraku_engine::authoring::check_ui_source("ui/dialogue.hks", &updated);
        assert!(diags2.is_empty(), "edited UI must still compile cleanly: {diags2:?}");

        // Test widget insertion & deletion
        let model2 = parse_ui_document(&updated, (2560, 1440));
        let root = model2.node(model2.root_container_id().unwrap());
        let with_btn = insert_widget_into_container(
            &updated,
            root,
            UiInsertWidgetKind::Button,
            (2560, 1440),
            None,
        );
        let diags3 = hiraku_engine::authoring::check_ui_source("ui/dialogue.hks", &with_btn);
        assert!(diags3.is_empty(), "inserted button must compile cleanly: {diags3:?}");

        // Test widget reordering across multi-child Column container tracks exact new node ID
        let title_src = ui_screen_template(UiScreenTemplate::Title, (1920, 1080));
        let title_m0 = parse_ui_document(&title_src, (1920, 1080));
        let root0 = title_m0.node(title_m0.root_container_id().unwrap());
        let with_bg = insert_widget_into_container(
            &title_src,
            root0,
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
            "Image should now be first child of Canvas"
        );

        // Validate all standalone VN UI screen templates compile cleanly with engine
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
            assert!(d.is_empty(), "{tmpl:?} template failed validation: {d:?}");
        }
    }

    #[test]
    fn parses_complex_rel_and_helper_ui_layouts() {
        let helper_src = r#"
fn art(tex: String) -> UiNode {
    image(tex)
}
global fn view() -> UiNode {
    canvas {
        art("ui/adv/frame/bottom").at(.abs(0, 1040)).size(.abs(2560, 400))
    }
}
"#;
        let model = parse_ui_document(helper_src, (2560, 1440));
        assert!(model.parse_error.is_none());
        assert!(
            model
                .nodes
                .iter()
                .any(|n| n.content_literal.as_deref() == Some("ui/adv/frame/bottom")),
            "should parse art() helper widgets"
        );

        let rel_src = r#"
global fn view() -> UiNode {
    canvas {
        image("ui/game/window_bg0").at(.rel(0, 72)).size(.rel(100, 28))
        button {
            image("ui/game_window/save_off").at(.rel(60, 94)).size(.rel(6, 4))
        }.onClick { ui.open(.save) }
    }
}
"#;
        let model = parse_ui_document(rel_src, (1920, 1080));
        assert!(model.parse_error.is_none());
        let bg = model
            .nodes
            .iter()
            .find(|n| n.content_literal.as_deref() == Some("ui/game/window_bg0"))
            .expect("should parse .rel() image widget");
        assert_eq!(bg.position.as_ref().unwrap().unit, UiCoordUnit::Rel);
        assert!(bg.resolved_rect[2] > 1900.0);

        let save_img = model
            .nodes
            .iter()
            .find(|n| n.content_literal.as_deref() == Some("ui/game_window/save_off"))
            .expect("should parse save button image");
        assert!(
            save_img.resolved_rect[0] > 1050.0 && save_img.resolved_rect[1] > 1000.0,
            "save_off should resolve to bottom-right, got {:?}",
            save_img.resolved_rect
        );
        let save_btn = model.node(save_img.parent_id.unwrap()).unwrap();
        assert_eq!(save_btn.kind, UiWidgetKind::Button);
        assert!(
            (save_btn.resolved_rect[0] - save_img.resolved_rect[0]).abs() < 1.0
                && (save_btn.resolved_rect[1] - save_img.resolved_rect[1]).abs() < 1.0,
            "unsized button wrapper should shrink-wrap child rect, got {:?}",
            save_btn.resolved_rect
        );
    }

    #[test]
    fn choice_options_exposes_lambda_button_for_visual_editing() {
        let src = r#"
global fn view() -> UiNode {
    canvas {
        choiceOptions { index: Int, label: String ->
            button(index) { text(label).fontSize(30) }
                .size(.abs(720, 72))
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
        let updated = update_widget_button_image(src, btn, "\"ui/select/normal\"");
        assert!(updated.contains(".buttonImage(\"ui/select/normal\")"));
        // Resizing a flow-laid-out child inside ChoiceOptions must not pin it with `.at(.abs(0, 0))`.
        let parent_rect = model.coord_reference_rect(btn.id, (1920, 1080));
        let r = btn.resolved_rect;
        let resized = update_widget_rect(src, btn, parent_rect, r[0], r[1], 1156.0, 134.0);
        assert!(resized.contains(".size(.abs(1156, 134))"));
        assert!(
            !resized.contains(".at("),
            "resizing a flow-layout choice button should not inject `.at(...)`: {resized}"
        );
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

        // Add .hovered, .pressed, .enabled, .hoveredSurface, .hoverScale, .pressScale, .onHoverChange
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
        let canvas = m4.nodes.iter().find(|n| n.kind == UiWidgetKind::Canvas).unwrap();
        let s5 = upsert_widget_modifier(&s4, canvas, "onShortcut", "(\"Escape\") { close() }");
        let m5 = parse_ui_document(&s5, (1920, 1080));
        let canvas5 = m5.nodes.iter().find(|n| n.kind == UiWidgetKind::Canvas).unwrap();
        let s6 = upsert_widget_modifier(&s5, canvas5, "pauseScene", "true");

        let diags = hiraku_engine::authoring::check_ui_source("ui/confirm.hks", &s6);
        assert!(diags.is_empty(), "multi-state button & shortcuts must compile: {diags:?}\n{s6}");

        // Remove modifier cleanly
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
            let call = format_modifier_call(spec.method, spec.default_syntax);
            let source = format!("global fn view() -> UiNode {{ canvas {{ spacer(){call} }} }}");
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
        canvas {
            let title = if enabled { "Ready" } else { "Waiting" }
            text(title)
        }
    } else {
        canvas { text("Disabled") }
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
        let base = r#"global fn view(close: Fn() -> Unit) -> UiNode {
    canvas {
        text("Base").at(.abs(40, 40)).size(.abs(300, 56)).fontSize(32).color(1, 1, 1, 1)
    }.onBack { close() }
}
"#;
        let all_kinds = [
            UiInsertWidgetKind::Image,
            UiInsertWidgetKind::Text,
            UiInsertWidgetKind::Button,
            UiInsertWidgetKind::ImageButton,
            UiInsertWidgetKind::Column,
            UiInsertWidgetKind::Row,
            UiInsertWidgetKind::Slider,
            UiInsertWidgetKind::Toggle,
            UiInsertWidgetKind::Checkbox,
            UiInsertWidgetKind::Scrollable,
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

        // Verify IfBranch, ElseBranch, LoopBlock, Scrollable, Slider, Progress, Checkbox, Spacer
        let complex = r#"global fn view(close: Fn() -> Unit) -> UiNode {
    var showExtra = true
    canvas {
        scrollable {
            column {
                if showExtra {
                    slider(0.5, 0.0, 1.0).size(.abs(320, 36)).skin("ui/track", "ui/fill", "ui/thumb").onChange { v: Float -> () }
                } else {
                    progress(0.4).range(0.0, 1.0).size(.abs(320, 20))
                }
                var idx = 0
                while idx < 2 {
                    row {
                        checkbox(false).size(.abs(32, 32)).onChange { b: Bool -> () }
                        spacer().size(.abs(12, 12))
                        text("Entry " + idx.toString()).fontSize(26).color(1, 1, 1, 1)
                    }.gap(8).centered()
                    idx = idx + 1
                }
            }.padding(16).gap(12)
        }.at(.abs(100, 100)).size(.abs(800, 600)).scrollSpeed(40.0).defaultScrollAnchor(.bottom)
    }.onBack { close() }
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

        // Update condition on IfBranch losslessly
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
    canvas {
        text("Screen A").at(.abs(40, 40)).size(.abs(320, 56)).fontSize(32).color(1, 1, 1, 1)
    }
}

global fn secondary(close: Fn(Bool) -> Unit) -> UiNode {
    canvas {
        button { text("Confirm").fontSize(30).color(1, 1, 1, 1) }.at(.abs(80, 120)).size(.abs(240, 64)).onClick { close(true) }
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

        // Add typed screen parameter, set close callback, add global var & helper fn
        let entry0 = m0.outline.active_entry().unwrap();
        let s1 = set_entry_close_callback(base, entry0, Some("String"));
        let m1 = parse_ui_document(&s1, (1920, 1080));
        let entry1 = m1.outline.active_entry().unwrap();
        assert_eq!(entry1.close_return_type.as_deref(), Some("String"));

        let s2 = upsert_entry_param(&s1, entry1, "page", "Int");
        let m2 = parse_ui_document(&s2, (1920, 1080));
        assert_eq!(m2.outline.active_entry().unwrap().params.len(), 2);
        assert!(s2.contains("global fn view(page: Int, close: Fn(String) -> Unit) -> UiNode"));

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
            "\"Page \" + n.toString()",
        );
        let m4 = parse_ui_document(&s4, (1920, 1080));
        assert_eq!(m4.outline.helpers.len(), 1);
        assert_eq!(m4.outline.helpers[0].name, "formatPage");
        let canvas4 = m4
            .nodes
            .iter()
            .find(|n| n.kind == UiWidgetKind::Canvas)
            .unwrap();
        let s5 = upsert_widget_modifier(&s4, canvas4, "onBack", "{ close(\"cancel\") }");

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

        let closed = parse_ui_callback_action("close(true)");
        assert_eq!(
            closed,
            UiCallbackAction::CloseModal {
                result: Some(ValueExpr::Literal(LiteralValue::Bool(true))),
            }
        );
        assert_eq!(render_ui_callback_action(&closed), "close(true)");

        let assign = parse_ui_callback_action("activeTab = 2");
        assert!(matches!(assign, UiCallbackAction::Assign(_)));
        assert_eq!(render_ui_callback_action(&assign), "activeTab = 2");
    }
}
