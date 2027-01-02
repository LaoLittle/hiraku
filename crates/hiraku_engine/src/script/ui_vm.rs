use std::collections::BTreeMap;

use hiraku_script::native::{
    FromHksValue, HksBindable, HksBinding, HksCallable, HksScriptType, IntoHksValue, NativeError,
    NativeRegistry,
};
use hiraku_script::{ScriptDuration, ScriptType, TextTemplate, Value};
#[cfg(test)]
use hiraku_script::{RenderOptions};
use thiserror::Error;

use crate::{glossary::{TermCatalog, TermId}, ui::{ScreenLayout, UiEffect, UiPhaseAnimation}};
#[cfg(test)]
use crate::{state::StoredValue, texture::TextureCatalog, ui::{ScreenNode, ScreenSpec}};

use crate::script::{animation::AnimationSpec, ui::UiContext};

mod audio;
mod display;
mod playback_preferences;
mod slot_actions;
mod callback;
pub(crate) use callback::{UiCallbackProgress, start_ui_callback_with_args};
#[cfg(test)]
pub(crate) use callback::evaluate_ui_callback_with_args;

const UI_NODE_HANDLE_TYPE: u32 = 0x5549_4e4f;

fn resolve_ui_text(value: TextTemplate, context: &UiVmContext) -> Result<String, UiVmError> {
    crate::script::text::render(&value.0, &context.values.localization)
        .map(|(_, rendered)| rendered)
        .map_err(|error| UiVmError::Invalid(error.to_string()))
}
const UI_EFFECT_HANDLE_TYPE: u32 = 0x5549_4546;
const UI_STDLIB_PATH: &str = "embedded://hiraku_engine/std/ui/widgets.hks";
const UI_STDLIB_SOURCE: &str = include_str!("std/ui.hks");

#[derive(Clone, Copy, hiraku_script::HksHandle)]
#[hks(name = "UiNode", handle_type = UI_NODE_HANDLE_TYPE)]
struct UiNodeHandle(u64);

#[derive(Clone, Copy, hiraku_script::HksHandle)]
#[hks(name = "UiEffect", handle_type = UI_EFFECT_HANDLE_TYPE)]
pub(crate) struct UiEffectHandle(u64);

/// A no-argument UI callback. Keep its signature in the native manifest so
/// closures are checked (and their statement results discarded) at compile time.
/// Named functions are valid callbacks too; this is not restricted to closures.
#[derive(Clone, Debug)]
struct UiVoidCallable(HksCallable);

impl FromHksValue for UiVoidCallable {
    fn from_hks_value(value: &Value) -> Result<Self, NativeError> {
        HksCallable::from_hks_value(value).map(Self)
    }
}

impl IntoHksValue for UiVoidCallable {
    fn into_hks_value(self) -> Value {
        self.0.into_value()
    }
}

impl HksScriptType for UiVoidCallable {
    fn hks_script_type<C>(_registry: &mut NativeRegistry<C>) -> ScriptType {
        ScriptType::Callable {
            contexts: Vec::new(),
            receiver: None,
            parameters: Vec::new(),
            result: Box::new(ScriptType::Unit),
        }
    }
}

/// UiNode currently erases the particular input widget, so its exact payload
/// still needs validation when materialized. Do not erase the callback's arity
/// and return type as well: every supported input sends one scalar and expects Unit.
struct UiInputCallable(HksCallable);

/// For callbacks whose scalar payload is known independently of widget kind,
/// retain the exact parameter type in the native compilation manifest.
struct UiScalarCallable<T>(HksCallable, std::marker::PhantomData<T>);

impl<T> FromHksValue for UiScalarCallable<T> {
    fn from_hks_value(value: &Value) -> Result<Self, NativeError> {
        HksCallable::from_hks_value(value).map(|callable| Self(callable, std::marker::PhantomData))
    }
}

impl<T: HksScriptType> HksScriptType for UiScalarCallable<T> {
    fn hks_script_type<C>(registry: &mut NativeRegistry<C>) -> ScriptType {
        ScriptType::Callable {
            contexts: Vec::new(),
            receiver: None,
            parameters: vec![T::hks_script_type(registry)],
            result: Box::new(ScriptType::Unit),
        }
    }
}

impl FromHksValue for UiInputCallable {
    fn from_hks_value(value: &Value) -> Result<Self, NativeError> {
        HksCallable::from_hks_value(value).map(Self)
    }
}

impl HksScriptType for UiInputCallable {
    fn hks_script_type<C>(_registry: &mut NativeRegistry<C>) -> ScriptType {
        ScriptType::Union(
            [ScriptType::Bool, ScriptType::Float, ScriptType::String]
                .into_iter()
                .map(|parameter| ScriptType::Callable {
                    contexts: Vec::new(),
                    receiver: None,
                    parameters: vec![parameter],
                    result: Box::new(ScriptType::Unit),
                })
                .collect(),
        )
    }
}

#[derive(Clone, Debug)]
enum UiDraftKind {
    Box,
    Column,
    Row,
    Grid(u16),
    Scrollable(crate::ui::Axis),
    Toggle(HksBindable<bool>),
    Checkbox(HksBindable<bool>),
    Slider(HksBindable<f64>, f64, f64, bool),
    TextInput(HksBindable<String>),
    ChoiceOptions(HksCallable),
    Image(String),
    Text(HksBindable<TextTemplate>),
    Term(TermId),
    Button(Value),
    Progress {
        value: HksBindable<f64>,
        min: f32,
        max: f32,
    },
    Spacer(Option<f32>),
}

hiraku_script::hks_define! {
#[hks(effect = pure)]
#[derive(Clone, Copy, Debug, PartialEq)]
enum UiTransition { Fade }
impl UiTransition {
    #[getter]
    fn fade() -> UiTransition { Self::Fade }
}
}

#[derive(Clone, Copy, Debug)]
enum UiTimingTarget {
    Animation,
    ScreenTransition,
    ContentTransition,
    Timer(usize),
}

#[derive(Clone, Debug)]
struct UiDraft {
    /// First root-only mount metadata modifier called on this draft, used to reject
    /// root-only modifiers on non-root child nodes during materialization.
    root_metadata_modifier: Option<&'static str>,
    viewport: crate::ui::UiViewport,
    overlay_order: Option<i32>,
    horizontal_focus: bool,
    confirm_on_faces: bool,
    allowed_overlays: Vec<String>,
    fade_duration: std::time::Duration,
    content_fade_duration: std::time::Duration,
    timers_paused: bool,
    pauses_scene: bool,
    timers: Vec<(ScriptDuration, HksCallable)>,
    timing_target: UiTimingTarget,
    on_update: Option<HksCallable>,
    on_advance: Option<HksCallable>,
    shortcuts: Vec<(crate::input::shortcut::Chord, HksCallable)>,
    on_back: Option<HksCallable>,
    dismissible: bool,
    on_two_finger_tap: Option<HksCallable>,
    on_three_finger_press: Option<HksCallable>,
    on_swipe: Option<Box<[Option<HksCallable>; 4]>>,
    on_pressed_change: Option<HksCallable>,
    on_hover_change: Option<HksCallable>,
    hover_mask: Option<std::sync::Arc<[bevy::math::Rect]>>,
    // Per-property reactive geometry slots (P0-6)
    width_binding: Option<HksBinding<crate::ui::Dim>>,
    height_binding: Option<HksBinding<crate::ui::Dim>>,
    pos_x_binding: Option<HksBinding<crate::ui::Dim>>,
    pos_y_binding: Option<HksBinding<crate::ui::Dim>>,
    slider_skin: Option<crate::ui::SliderSkin<String>>,
    kind: UiDraftKind,
    content: Option<UiVoidCallable>,
    hovered: Option<UiVoidCallable>,
    pressed: Option<UiVoidCallable>,
    checked: Option<UiVoidCallable>,
    on_click: Option<UiVoidCallable>,
    on_change: Option<HksCallable>,
    on_commit: Option<HksCallable>,
    placeholder: Option<String>,
    layout: ScreenLayout,
    enabled: bool,
    enabled_binding: Option<HksBinding<bool>>,
    visible: bool,
    visible_binding: Option<HksBinding<bool>>,
    opacity: Option<f32>,
    opacity_binding: Option<HksBinding<f64>>,
    hovered_when_disabled: bool,
    hover_scale: f32,
    hover_active: Option<HksBinding<bool>>,
    text_reveal: Option<HksBinding<i64>>,
    press_scale: f32,
    scroll_speed: f32,
    default_scroll_anchor: crate::ui::ScrollAnchor,
    drag_scroll: bool,
    hovered_surface: Option<[f32; 4]>,
    text_size: Option<f32>,
    text_color: Option<[f32; 4]>,
    text_align: Option<f32>,
    background_texture: Option<String>,
    button_background_texture: Option<String>,
    button_hovered_background_texture: Option<String>,
    overlay: Option<[f32; 4]>,
    animation: Option<AnimationSpec>,
    phase_animation: Option<UiPhaseAnimation>,
    shader_custom_uniform: Option<Vec<u8>>,
}

impl UiDraft {
    fn new(kind: UiDraftKind, content: Option<UiVoidCallable>) -> Self {
        Self {
            root_metadata_modifier: None,
            viewport: crate::ui::UiViewport::Output,
            overlay_order: None,
            horizontal_focus: false,
            confirm_on_faces: false,
            allowed_overlays: Vec::new(),
            timers: Vec::new(),
            timing_target: UiTimingTarget::Animation,
            on_update: None,
            on_advance: None,
            shortcuts: Vec::new(),
            on_back: None,
            dismissible: false,
            on_two_finger_tap: None,
            on_three_finger_press: None,
            on_swipe: None,
            on_pressed_change: None,
            on_hover_change: None,
            hover_mask: None,
            width_binding: None,
            height_binding: None,
            pos_x_binding: None,
            pos_y_binding: None,
            timers_paused: false,
            fade_duration: std::time::Duration::ZERO,
            content_fade_duration: std::time::Duration::ZERO,
            pauses_scene: false,
            kind,
            slider_skin: None,
            content,
            hovered: None,
            pressed: None,
            checked: None,
            on_click: None,
            on_change: None,
            on_commit: None,
            placeholder: None,
            layout: ScreenLayout::default(),
            enabled: true,
            enabled_binding: None,
            visible: true,
            visible_binding: None,
            opacity: None,
            opacity_binding: None,
            hovered_when_disabled: false,
            hover_scale: 1.0,
            hover_active: None,
            text_reveal: None,
            press_scale: 1.0,
            scroll_speed: 48.0,
            default_scroll_anchor: crate::ui::ScrollAnchor::Start,
            drag_scroll: false,
            hovered_surface: None,
            text_size: None,
            text_color: None,
            text_align: None,
            background_texture: None,
            button_background_texture: None,
            button_hovered_background_texture: None,
            overlay: None,
            animation: None,
            phase_animation: None,
            shader_custom_uniform: None,
        }
    }

    fn mark_root_metadata(&mut self, modifier: &'static str) {
        if self.root_metadata_modifier.is_none() {
            self.root_metadata_modifier = Some(modifier);
        }
    }
}

pub(crate) struct UiVmContext {
    symbols: hiraku_script::symbol::SymbolManifest,
    read_mode: crate::storage::ui_queries::ReadMode,
    // Populated only while rendering a tree, not by deferred handlers or properties.
    profile_reads: Option<evaluation::ProfileReads>,
    manifest: Option<std::sync::Arc<hiraku_script::BuiltinManifest>>,
    program: Option<hiraku_script::LinkedProgram>,
    document: Option<std::sync::Arc<hiraku_ui::UiDocument>>,
    render_vm: Option<evaluation::UiRenderVm>,
    story_hks_cache: std::cell::RefCell<BTreeMap<String, Value>>,
    pub(crate) in_callback: bool,
    modal_instance_id: Option<u64>,
    modal_close_consumed: bool,
    role_codec: Option<crate::script::capabilities::ui_roles::UiRoleCodec>,
    pub(crate) ui_call_origin: Option<String>,
    owned_globals: std::collections::BTreeSet<String>,
    local_globals: BTreeMap<String, Value>,
    library_globals: BTreeMap<String, Value>,
    library_names: std::collections::BTreeSet<String>,
    initialized_modules: std::collections::BTreeSet<String>,
    pub(crate) values: UiContext,
    modifiers: crate::input::shortcut::Modifiers,
    dispatch_time: hiraku_script::ScriptDuration,
    terms: TermCatalog,
    next_node: u64,
    nodes: BTreeMap<u64, UiDraft>,
    hover_sites: BTreeMap<crate::ui::UiNodeOrigin, usize>,
    next_effect: u64,
    effects: BTreeMap<u64, UiEffect>,
    audio: audio::AudioDrafts,
    pub(crate) navigation_origin: Option<String>,
}

impl UiVmContext {
    fn new(values: UiContext, terms: TermCatalog) -> Self {
        Self {
            symbols: Default::default(),
            read_mode: Default::default(),
            profile_reads: None,
            manifest: None,
            program: None,
            document: None,
            render_vm: None,
            story_hks_cache: Default::default(),
            in_callback: false,
            modal_instance_id: None,
            modal_close_consumed: false,
            role_codec: None,
            ui_call_origin: None,
            owned_globals: Default::default(),
            local_globals: Default::default(),
            library_globals: Default::default(),
            library_names: Default::default(),
            initialized_modules: Default::default(),
            values,
            modifiers: Default::default(),
            dispatch_time: hiraku_script::ScriptDuration::ZERO,
            terms,
            next_node: 0,
            nodes: BTreeMap::new(),
            hover_sites: BTreeMap::new(),
            next_effect: 0,
            effects: BTreeMap::new(),
            audio: Default::default(),
            navigation_origin: None,
        }
    }

    fn with_navigation_origin(mut self, origin: impl Into<String>) -> Self {
        self.navigation_origin = Some(origin.into());
        self
    }

    fn insert(&mut self, draft: UiDraft) -> UiNodeHandle {
        self.next_node += 1;
        self.nodes.insert(self.next_node, draft);
        UiNodeHandle(self.next_node)
    }

    fn node_mut(&mut self, handle: UiNodeHandle) -> Result<&mut UiDraft, NativeError> {
        self.nodes
            .get_mut(&handle.0)
            .ok_or_else(|| NativeError::message(format!("unknown UiNode handle {}", handle.0)))
    }

    fn insert_effect(&mut self, effect: UiEffect) -> UiEffectHandle {
        self.next_effect += 1;
        self.effects.insert(self.next_effect, effect);
        UiEffectHandle(self.next_effect)
    }
}

#[derive(Debug, Error)]
pub(crate) enum UiVmError {
    #[error("UI query is preparing")]
    Preparing,
    #[error("declarative UI runtime failed: {0}")]
    Runtime(String),
    #[error("invalid declarative UI: {0}")]
    Invalid(String),
}

impl UiVmError {
    pub(crate) fn report_property(&self, context: &str) {
        if !matches!(self, Self::Preparing) {
            crate::script::emit_script_diagnostic(context, &self.to_string());
        }
    }
}

#[cfg(test)]
mod dependency_tests;


#[cfg(test)]
mod tests;

mod registration;
pub(crate) use registration::{
    decode_reactive_position_dim, decode_reactive_size_dim, ui_registry as build_ui_registry,
};
#[cfg(test)]
use registration::ui_registry;

mod evaluation;
pub(super) use evaluation::validate_ui_project_entry;
#[cfg(test)]
pub(crate) use evaluation::{check_ui_source, evaluate_ui_component_named_with_args};
pub(crate) use evaluation::{
    StoryModelTypes, UiComposition, UiProjectSources, UiPropertyEvaluator, authoring_api,
    authoring_api_with_modules, base_ui_manifest_hash_with_modules,
    check_ui_entry_project_source, check_ui_entry_project_source_with_modules,
    check_ui_project_sources, check_ui_project_sources_with_modules,
    check_ui_source_with_modules, compile_project_ui_documents_with_modules,
    evaluate_ui_project_with_args, project_error_text, refresh_ui_property_models,
    ui_manifest_for_bundle, ui_stdlib_source, validate_ui_source,
    validate_ui_source_with_modules,
};
pub(crate) use evaluation::{collect_ui_texts, prepare_ui_project_with_args};
#[cfg(test)]
pub(crate) use evaluation::{evaluate_ui_sources_with_args, ui_project_sources};
#[cfg(test)]
pub(crate) use evaluation::{evaluate_ui_callback, evaluate_ui_component_named, evaluate_ui_reactive_binding};

mod materialization;
