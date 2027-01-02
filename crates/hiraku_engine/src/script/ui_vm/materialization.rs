use crate::script::ui_vm::evaluation::{
    closure_children, closure_children_with_args, context_globals_for_names,
    evaluate_binding_value, has_uninitialized_module_dependencies, reactive_binding, stored_to_hks,
};
use crate::script::ui_vm::registration::{
    decode_reactive_position_dim, decode_reactive_size_dim, finite_f32,
};
use crate::script::ui_vm::{
    UiDraft, UiDraftKind, UiNodeHandle, UiVmContext, UiVmError, UiVoidCallable,
    resolve_ui_text,
};
use crate::state::StoredValue;
use crate::texture::TextureCatalog;
use crate::ui::{
    Align, Axis, BarNode, ButtonNode, ContainerNode, GridNode, PropertyComputation,
    ScreenImageButtonNode, ScreenImageNode, ScreenLayout, ScreenNode, ScreenSpec, ScreenTexture,
    ScrollableNode, SpacerNode, TextNode, ToggleNode, UiCallback,
};
use hiraku_script::native::{FromHksValue, HksBindable, HksCallable, IntoHksValue, NativeRegistry};
use hiraku_script::{ScriptType, TextTemplate, Value};
use std::collections::BTreeMap;

pub(crate) fn materialize_screen(
    root: UiNodeHandle,
    program: &hiraku_script::LinkedProgram,
    registry: &NativeRegistry<UiVmContext>,
    context: &mut UiVmContext,
    textures: &TextureCatalog,
) -> Result<ScreenSpec, UiVmError> {
    let mut draft = context
        .nodes
        .remove(&root.0)
        .ok_or_else(|| UiVmError::Invalid("UI root handle no longer exists".into()))?;
    if let Some(handler) = &draft.on_update {
        validate_input_handler(handler, &ScriptType::Duration, program)?;
    }
    let viewport = draft.viewport;
    let overlay = draft.overlay;
    let overlay_order = draft.overlay_order;
    let horizontal_focus = draft.horizontal_focus;
    let confirm_on_faces = draft.confirm_on_faces;
    let on_update = draft.on_update.take();
    let on_advance = draft.on_advance.take();
    let shortcuts = std::mem::take(&mut draft.shortcuts);
    let on_back = draft.on_back.take();
    let dismissible = draft.dismissible;
    let on_two_finger_tap = draft.on_two_finger_tap.take();
    let on_three_finger_press = draft.on_three_finger_press.take();
    let on_swipe = draft.on_swipe.take();
    let allowed_overlays = std::mem::take(&mut draft.allowed_overlays);
    let timers_paused = draft.timers_paused;
    let fade_duration = draft.fade_duration;
    let content_fade_duration = draft.content_fade_duration;
    let pauses_scene = draft.pauses_scene;
    let timers = std::mem::take(&mut draft.timers);

    let root_node = materialize_draft_inner(
        draft,
        crate::ui::ButtonParentAxisConstraint::AuthoredRoot,
        program,
        registry,
        context,
        textures,
    )?;
    Ok(ScreenSpec {
        root: root_node,
        viewport,
        overlay,
        overlay_order,
        horizontal_focus,
        confirm_on_faces,
        on_update: on_update.map(|handler| ui_callback(handler, program, context)),
        on_advance: on_advance.map(|handler| ui_callback(handler, program, context)),
        shortcuts: (!shortcuts.is_empty()).then(|| {
            crate::input::shortcut::Bindings::new(
                shortcuts
                    .into_iter()
                    .map(|(key, handler)| (key, ui_callback(handler, program, context))),
            )
        }),
        on_back: on_back.map(|handler| ui_callback(handler, program, context)),
        dismissible,
        on_two_finger_tap: on_two_finger_tap.map(|handler| ui_callback(handler, program, context)),
        on_three_finger_press: on_three_finger_press
            .map(|handler| ui_callback(handler, program, context)),
        on_swipe: on_swipe.map(|handlers| {
            Box::new((*handlers).map(|handler| {
                handler.map(|handler| ui_callback(handler, program, context))
            }))
        }),
        allowed_overlays,
        timers_paused,
        fade_duration,
        content_fade_duration,
        pauses_scene,
        timers: timers
            .into_iter()
            .map(|(seconds, handler)| (seconds, ui_callback(handler, program, context)))
            .collect(),
        composition: None,
        modal_instance_id: context.modal_instance_id,
    })
}

fn disable_choice_buttons(node: &mut ScreenNode) {
    match node {
        ScreenNode::Button(button) => {
            button.enabled = false;
            button.enabled_binding = None;
            button.reactive_enabled = None;
        }
        ScreenNode::ImageButton(button) => {
            button.enabled = false;
            button.enabled_binding = None;
            button.reactive_enabled = None;
        }
        _ => {}
    }
    node.visit_children_mut(disable_choice_buttons);
}

pub(crate) fn ui_callback(
    handler: HksCallable,
    program: &hiraku_script::LinkedProgram,
    context: &UiVmContext,
) -> UiCallback {
    let access = context
        .document
        .as_ref()
        .map(|doc| doc.callable_access(handler.value()))
        .unwrap_or_else(|| {
            std::sync::Arc::new(hiraku_ui::analyze_callable_access(
                program,
                handler.value(),
                false,
            ))
        });
    let uninitialized_deps = has_uninitialized_module_dependencies(
        program,
        &access.modules,
        &context.initialized_modules,
    );
    let (required_globals, owned_globals) = if !access.opaque && !uninitialized_deps {
        let required: std::collections::BTreeSet<String> =
            access.all_globals().cloned().collect();
        let owned: std::collections::BTreeSet<String> = required
            .iter()
            .filter(|name| {
                context.owned_globals.contains(*name) || context.library_names.contains(*name)
            })
            .cloned()
            .collect();
        (required, owned)
    } else {
        let owned: std::collections::BTreeSet<String> = context
            .owned_globals
            .union(&context.library_names)
            .cloned()
            .collect();
        let owner = match handler.value() {
            Value::Function { module, .. } | Value::Closure { module, .. } => module.unwrap_or(0),
            _ => 0,
        };
        let module_globals = context
            .document
            .as_ref()
            .map(|doc| doc.module_referenced_globals(owner))
            .unwrap_or_else(|| {
                std::sync::Arc::new(hiraku_ui::collect_module_referenced_globals(program, owner))
            });
        let mut required = owned.clone();
        required.extend(module_globals.iter().cloned());
        (required, owned)
    };
    let globals = context_globals_for_names(context, &required_globals);
    UiCallback {
        modifiers: Default::default(),
        dispatch_time: hiraku_script::ScriptDuration::ZERO,
        owned_globals,
        initialized_modules: context.initialized_modules.clone(),
        program: program.clone(),
        callable: std::sync::Arc::new(handler.into_value()),
        globals: std::sync::Arc::new(globals),
        required_globals: std::sync::Arc::new(required_globals),
        origin: context.navigation_origin.clone(),
        role_codec: context.role_codec,
        modal_instance_id: context.modal_instance_id,
    }
}

fn input_value<T: IntoHksValue + hiraku_script::native::HksScriptType>(
    value: HksBindable<T>,
    program: &hiraku_script::LinkedProgram,
    registry: &NativeRegistry<UiVmContext>,
    context: &mut UiVmContext,
) -> Result<(Value, Option<PropertyComputation>), UiVmError> {
    match value {
        HksBindable::Value(value) => Ok((value.into_hks_value(), None)),
        HksBindable::Binding(binding) => {
            let reactive = reactive_binding(&binding, program, context, registry);
            let value = evaluate_binding_value(&reactive, registry, context)?;
            Ok((value, Some(reactive)))
        }
    }
}

fn input_node(
    draft: &UiDraft,
    kind: crate::ui::InputKind,
    value: Value,
    reactive_value: Option<PropertyComputation>,
    program: &hiraku_script::LinkedProgram,
    context: &UiVmContext,
    registry: &NativeRegistry<UiVmContext>,
) -> Result<ScreenNode, UiVmError> {
    let expected = match kind {
        crate::ui::InputKind::Checkbox => ScriptType::Bool,
        crate::ui::InputKind::Slider { .. } => ScriptType::Float,
        crate::ui::InputKind::TextInput { .. } => ScriptType::String,
    };
    for handler in [&draft.on_change, &draft.on_commit].into_iter().flatten() {
        validate_input_handler(handler, &expected, program)?;
    }
    let value = match (&kind, value) {
        (crate::ui::InputKind::Checkbox, Value::Bool(value)) => StoredValue::Bool(value),
        (crate::ui::InputKind::Slider { min, max, .. }, Value::Number(value)) if value.is_finite() => {
            StoredValue::Float(value.clamp(*min, *max))
        }
        (crate::ui::InputKind::TextInput { .. }, Value::String(value)) => {
            StoredValue::String(value)
        }
        _ => {
            return Err(UiVmError::Invalid(format!(
                "input value requires {expected:?}; numeric values must be finite"
            )));
        }
    };
    Ok(ScreenNode::Input(crate::ui::InputNode {
        slider_skin: None,
        kind,
        value,
        enabled: draft.enabled,
        reactive_enabled: draft
            .enabled_binding
            .as_ref()
            .map(|binding| reactive_binding(binding, program, context, registry)),
        layout: draft.layout.clone(),
        text_size: draft.text_size,
        text_color: draft.text_color,
        background: draft.layout.surface,
        reactive_value,
        on_change: draft
            .on_change
            .clone()
            .map(|handler| ui_callback(handler, program, context)),
        on_commit: draft
            .on_commit
            .clone()
            .map(|handler| ui_callback(handler, program, context)),
    }))
}

fn validate_input_handler(
    handler: &HksCallable,
    expected: &ScriptType,
    program: &hiraku_script::LinkedProgram,
) -> Result<(), UiVmError> {
    let signature = callable_signature(handler, program);
    if signature.is_some_and(|signature| {
        signature.parameters == [expected.clone()]
            && matches!(signature.result, ScriptType::Unit | ScriptType::Never)
    }) {
        return Ok(());
    }
    Err(UiVmError::Invalid(format!(
        "input handler requires ({expected:?}) -> Unit; annotate the callback parameter, for example {{ value: {expected:?} -> ... }}"
    )))
}

fn callable_signature<'a>(
    handler: &HksCallable,
    program: &'a hiraku_script::LinkedProgram,
) -> Option<&'a hiraku_script::FunctionSignature> {
    match handler.value() {
        Value::Closure {
            module: Some(module),
            region,
            ..
        } => program
            .modules
            .get(*module as usize)
            .and_then(|module| module.execution_bytecode().regions.get(*region as usize))
            .map(|region| &region.signature),
        Value::Function {
            module: Some(module),
            symbol,
        } => program
            .modules
            .get(*module as usize)
            .and_then(|module| {
                let code = module.execution_bytecode();
                code.function_index(*symbol)
                    .map(|index| &code.functions()[index])
            })
            .map(|function| &function.signature),
        _ => None,
    }
}

fn resolve_draft_layout(
    draft: &mut UiDraft,
    program: &hiraku_script::LinkedProgram,
    registry: &NativeRegistry<UiVmContext>,
    context: &mut UiVmContext,
    textures: &TextureCatalog,
) -> Result<(), UiVmError> {
    // Per-property reactive geometry slots (P0-6)
    if let Some(binding) = draft.width_binding.as_ref() {
        let reactive = reactive_binding(binding, program, context, registry);
        let value = evaluate_binding_value(&reactive, registry, context)?;
        draft.layout.width = Some(
            decode_reactive_size_dim(&value, "UI width")
                .map_err(|e| UiVmError::Invalid(e.to_string()))?,
        );
        draft.layout.reactive_width = Some(Box::new(reactive));
    } else {
        draft.layout.reactive_width = None;
    }
    if let Some(binding) = draft.height_binding.as_ref() {
        let reactive = reactive_binding(binding, program, context, registry);
        let value = evaluate_binding_value(&reactive, registry, context)?;
        draft.layout.height = Some(
            decode_reactive_size_dim(&value, "UI height")
                .map_err(|e| UiVmError::Invalid(e.to_string()))?,
        );
        draft.layout.reactive_height = Some(Box::new(reactive));
    } else {
        draft.layout.reactive_height = None;
    }
    if let Some(binding) = draft.pos_x_binding.as_ref() {
        let reactive = reactive_binding(binding, program, context, registry);
        let value = evaluate_binding_value(&reactive, registry, context)?;
        draft.layout.position_x = Some(
            decode_reactive_position_dim(&value, "UI position x")
                .map_err(|e| UiVmError::Invalid(e.to_string()))?,
        );
        draft.layout.reactive_position_x = Some(Box::new(reactive));
    } else {
        draft.layout.reactive_position_x = None;
    }
    if let Some(binding) = draft.pos_y_binding.as_ref() {
        let reactive = reactive_binding(binding, program, context, registry);
        let value = evaluate_binding_value(&reactive, registry, context)?;
        draft.layout.position_y = Some(
            decode_reactive_position_dim(&value, "UI position y")
                .map_err(|e| UiVmError::Invalid(e.to_string()))?,
        );
        draft.layout.reactive_position_y = Some(Box::new(reactive));
    } else {
        draft.layout.reactive_position_y = None;
    }
    if draft.layout.weight.is_some() && draft.layout.positioned {
        return Err(UiVmError::Invalid(
            "weight cannot be used on an absolutely positioned node (.position)".into(),
        ));
    }
    if let Some(path) = draft.background_texture.as_deref() {
        draft.layout.background_texture = Some(resolve_texture(textures, path)?);
    }
    draft.layout.hidden = !draft.visible;
    draft.layout.animation = draft.animation;
    draft.layout.phase_animation = draft.phase_animation.clone();
    if draft.layout.hover_offset.is_some() && draft.phase_animation.is_some() {
        return Err(UiVmError::Invalid(
            "hoverOffset and a phase animation require separate nested nodes".into(),
        ));
    }
    if draft.layout.hover_offset.is_some()
        && draft.animation.is_some_and(|animation| animation.repeats())
    {
        return Err(UiVmError::Invalid(
            "hoverOffset requires a non-repeating transition".into(),
        ));
    }
    if let Some(binding) = &draft.hover_active {
        let reactive = reactive_binding(binding, program, context, registry);
        let value = evaluate_binding_value(&reactive, registry, context)?;
        draft.layout.hover_active =
            bool::from_hks_value(&value).map_err(|error| UiVmError::Invalid(error.to_string()))?;
        draft.layout.reactive_hover_active = Some(reactive);
    }
    if let Some(binding) = &draft.text_reveal {
        let reactive = reactive_binding(binding, program, context, registry);
        let value = evaluate_binding_value(&reactive, registry, context)?;
        draft.layout.text_reveal = Some(
            u32::try_from(
                i64::from_hks_value(&value)
                    .map_err(|error| UiVmError::Invalid(error.to_string()))?,
            )
            .map_err(|_| {
                UiVmError::Invalid("reveal count must fit a nonnegative 32-bit integer".into())
            })?,
        );
        draft.layout.reactive_text_reveal = Some(reactive);
    }
    draft.layout.visible_binding = None;
    let control = matches!(draft.kind, UiDraftKind::Button(_) | UiDraftKind::Toggle(_)
        | UiDraftKind::Checkbox(_) | UiDraftKind::TextInput(_) | UiDraftKind::Slider(..));
    let mut hover_enabled = None;
    if let Some(binding) = &draft.enabled_binding {
        let reactive = reactive_binding(binding, program, context, registry);
        let value = evaluate_binding_value(&reactive, registry, context)?;
        draft.enabled =
            bool::from_hks_value(&value).map_err(|error| UiVmError::Invalid(error.to_string()))?;
        // Controls already have a live enabled model. Decorative hit regions
        // need their own predicate without becoming a clickable control.
        if draft.on_hover_change.is_some() && !control {
            hover_enabled = Some(Box::new(reactive));
        }
    }
    if let Some(handler) = draft.on_hover_change.take() {
        validate_input_handler(&handler, &ScriptType::Bool, program)?;
        let site = crate::ui::UiNodeOrigin::of(handler.value())
            .ok_or_else(|| UiVmError::Invalid("hover handler requires a linked callable".into()))?;
        let count = context.hover_sites.entry(site).or_default();
        let occurrence = *count;
        *count += 1;
        draft.layout.on_hover_change = Some(Box::new(crate::ui::HoverHandler {
            site, occurrence, callback: ui_callback(handler, program, context),
            mask: draft.hover_mask.take(),
            enabled: control || draft.enabled, reactive_enabled: hover_enabled,
        }));
    }
    if let Some(binding) = &draft.visible_binding {
        let reactive = reactive_binding(binding, program, context, registry);
        let value = evaluate_binding_value(&reactive, registry, context)?;
        draft.layout.hidden =
            !bool::from_hks_value(&value).map_err(|error| UiVmError::Invalid(error.to_string()))?;
        draft.layout.reactive_visibility = Some(reactive);
    }
    if let Some(binding) = &draft.opacity_binding {
        let reactive = reactive_binding(binding, program, context, registry);
        let value = evaluate_binding_value(&reactive, registry, context)?;
        let alpha = f64::from_hks_value(&value)
            .map_err(|error| UiVmError::Invalid(error.to_string()))?;
        if !alpha.is_finite() || !(0.0..=1.0).contains(&alpha) {
            return Err(UiVmError::Invalid(
                "UI opacity must be finite and between 0 and 1".into(),
            ));
        }
        draft.layout.opacity = Some(alpha as f32);
        draft.layout.reactive_opacity = Some(reactive);
    } else {
        draft.layout.opacity = draft.opacity;
        draft.layout.reactive_opacity = None;
    }
    if (draft.layout.opacity.is_some() || draft.layout.reactive_opacity.is_some())
        && !draft.layout.keyframes.is_empty()
    {
        return Err(UiVmError::Invalid(
            "opacity and keyframes cannot be combined on the same node; wrap in a container".into(),
        ));
    }
    Ok(())
}

fn materialize_node(
    handle: UiNodeHandle,
    program: &hiraku_script::LinkedProgram,
    registry: &NativeRegistry<UiVmContext>,
    context: &mut UiVmContext,
    textures: &TextureCatalog,
) -> Result<ScreenNode, UiVmError> {
    materialize_node_inner(
        handle,
        crate::ui::ButtonParentAxisConstraint::Other,
        program,
        registry,
        context,
        textures,
    )
}

fn validate_flex_children_weights(children: &[ScreenNode], horizontal: bool) -> Result<(), UiVmError> {
    for child in children {
        let layout = child.layout();
        if layout.weight.is_some() {
            let explicit_main = if horizontal {
                layout.width.is_some() || layout.reactive_width.is_some()
            } else {
                layout.height.is_some() || layout.reactive_height.is_some()
            };
            if explicit_main {
                return Err(UiVmError::Invalid(format!(
                    "weight cannot be combined with an explicit {} on the same node",
                    if horizontal { "width" } else { "height" }
                )));
            }
        }
    }
    Ok(())
}

fn materialize_node_inner(
    handle: UiNodeHandle,
    parent: crate::ui::ButtonParentAxisConstraint,
    program: &hiraku_script::LinkedProgram,
    registry: &NativeRegistry<UiVmContext>,
    context: &mut UiVmContext,
    textures: &TextureCatalog,
) -> Result<ScreenNode, UiVmError> {
    let draft = context
        .nodes
        .remove(&handle.0)
        .ok_or_else(|| UiVmError::Invalid(format!("unknown UiNode handle {}", handle.0)))?;
    materialize_draft_inner(draft, parent, program, registry, context, textures)
}

fn materialize_draft_inner(
    mut draft: UiDraft,
    parent: crate::ui::ButtonParentAxisConstraint,
    program: &hiraku_script::LinkedProgram,
    registry: &NativeRegistry<UiVmContext>,
    context: &mut UiVmContext,
    textures: &TextureCatalog,
) -> Result<ScreenNode, UiVmError> {
    let is_root = parent == crate::ui::ButtonParentAxisConstraint::AuthoredRoot;
    if !is_root && let Some(modifier) = draft.root_metadata_modifier {
        return Err(UiVmError::Invalid(format!(
            "{modifier} is only valid on the root UI node"
        )));
    }
    resolve_draft_layout(&mut draft, program, registry, context, textures)?;
    match draft.kind {
        UiDraftKind::Checkbox(ref value) => {
            let (value, reactive_value) = input_value(value.clone(), program, registry, context)?;
            input_node(
                &draft,
                crate::ui::InputKind::Checkbox,
                value,
                reactive_value,
                program,
                context,
                registry,
            )
        }
        UiDraftKind::Slider(ref value, min, max, vertical) => {
            let (value, reactive_value) = input_value(value.clone(), program, registry, context)?;
            let mut node = input_node(
                &draft,
                crate::ui::InputKind::Slider { min, max, vertical },
                value,
                reactive_value,
                program,
                context,
                registry,
            )?;
            if let ScreenNode::Input(input) = &mut node {
                input.slider_skin = draft
                    .slider_skin
                    .as_ref()
                    .map(|(track, fill, thumb)| {
                        let resolve = |name: &str| resolve_texture(textures, name);
                        Ok::<_, UiVmError>((
                            track.as_deref().map(resolve).transpose()?,
                            fill.as_deref().map(resolve).transpose()?,
                            resolve(thumb)?,
                        ))
                    })
                    .transpose()?;
            }
            Ok(node)
        }
        UiDraftKind::TextInput(ref value) => {
            let (value, reactive_value) = input_value(value.clone(), program, registry, context)?;
            input_node(
                &draft,
                crate::ui::InputKind::TextInput {
                    placeholder: draft.placeholder.clone().unwrap_or_default(),
                },
                value,
                reactive_value,
                program,
                context,
                registry,
            )
        }
        UiDraftKind::Box => {
            let child_handles = closure_children(draft.content, program, registry, context)?;
            let children = child_handles
                .into_iter()
                .map(|child| materialize_node(child, program, registry, context, textures))
                .collect::<Result<Vec<_>, _>>()?;
            for child in &children {
                if child.layout().weight.is_some() {
                    return Err(UiVmError::Invalid(
                        "weight is only valid on direct children of row or column".into(),
                    ));
                }
            }
            Ok(ScreenNode::Box(ContainerNode {
                layout: draft.layout,
                children,
            }))
        }
        UiDraftKind::Grid(columns) => {
            let child_handles = closure_children(draft.content, program, registry, context)?;
            let children = child_handles
                .into_iter()
                .map(|child| materialize_node(child, program, registry, context, textures))
                .collect::<Result<Vec<_>, _>>()?;
            for child in &children {
                if child.layout().weight.is_some() {
                    return Err(UiVmError::Invalid(
                        "weight is only valid on direct children of row or column".into(),
                    ));
                }
            }
            Ok(ScreenNode::Grid(GridNode {
                columns,
                layout: draft.layout,
                children,
            }))
        }
        UiDraftKind::Image(path) => {
            let mut layout = draft.layout;
            if let Some(shader) = &mut layout.shader {
                if let Some(bytes) = draft.shader_custom_uniform {
                    shader.custom_uniform = Some(bytes);
                }
                if layout.keyframes.is_empty() && layout.track.is_none() {
                    return Err(UiVmError::Invalid(
                        "shader images require a keyframe timeline".into(),
                    ));
                }
                for key in &mut shader.textures {
                    let texture = resolve_texture(textures, key)?;
                    if texture.rect.is_some() {
                        return Err(UiVmError::Invalid(
                            "shader auxiliary textures must be whole textures".into(),
                        ));
                    }
                    // Packaged Windows catalogs may carry `\` separators.
                    *key = texture.path.replace('\\', "/");
                }
            }
            let texture = resolve_texture(textures, &path)?;
            if (layout.shader.is_some()
                || layout.track.is_some()
                || layout.keyframes.iter().any(|key| {
                    matches!(
                        key,
                        crate::ui::UiKeyframe::Quad(..) | crate::ui::UiKeyframe::QuadStepAlpha(..)
                    )
                }))
                && layout.flip_x
            {
                return Err(UiVmError::Invalid("projected shader tracks require unflipped images; encode reflection in quad axes".into()));
            }
            let placeholder = draft.placeholder.as_deref()
                .map(|name| resolve_texture(textures, name))
                .transpose()?;
            Ok(ScreenNode::Image(ScreenImageNode { texture, placeholder, layout }))
        }
        UiDraftKind::Text(binding) => {
            let mut layout = draft.layout.clone();
            if let Some(underline) = &mut layout.text_underline {
                underline.texture = resolve_texture(textures, &underline.texture.path)?;
            }
            let (text, reactive) = match binding {
                HksBindable::Value(value) => (resolve_ui_text(value, context)?, None),
                HksBindable::Binding(binding) => {
                    let mut reactive = reactive_binding(&binding, program, context, registry);
                    let value = evaluate_binding_value(&reactive, registry, context)?;
                    if matches!(value, Value::TextTemplate(_)) {
                        let key = "\0service/localization".to_owned();
                        reactive.dependencies.insert(key.clone());
                        reactive.globals.insert(
                            key,
                            Value::Int(context.values.service_revision("localization") as i64),
                        );
                    }
                    let value = TextTemplate::from_hks_value(&value)
                        .map_err(|error| UiVmError::Invalid(error.to_string()))?;
                    (resolve_ui_text(value, context)?, Some(reactive))
                }
            };
            let is_template = reactive.is_none() && text.contains("${");
            let text = if is_template {
                context
                    .values
                    .expand_binding(&text)
                    .map_err(|error| UiVmError::Invalid(error.to_string()))?
            } else {
                text
            };
            hiraku_text::parse(&text).map_err(|error| UiVmError::Invalid(error.to_string()))?;
            Ok(ScreenNode::Text(TextNode {
                binding: is_template.then(|| text.clone()),
                reactive_text: if is_template { None } else { reactive },
                text,
                size: draft.text_size.unwrap_or(28.0),
                color: draft.text_color,
                align: draft.text_align,
                layout,
            }))
        }
        UiDraftKind::Term(term) => {
            let definition = context
                .terms
                .get(term)
                .ok_or_else(|| UiVmError::Invalid("interned term no longer exists".into()))?;
            Ok(ScreenNode::Text(TextNode {
                text: definition.name.clone(),
                binding: None,
                reactive_text: None,
                size: 28.0,
                color: None,
                align: None,
                layout: draft.layout,
            }))
        }
        UiDraftKind::Spacer(size) => Ok(ScreenNode::Spacer(SpacerNode {
            size,
            layout: draft.layout,
        })),
        UiDraftKind::Progress { value, min, max } => {
            let (value, reactive) = match value {
                HksBindable::Value(value) => (value, None),
                HksBindable::Binding(binding) => {
                    let reactive = reactive_binding(&binding, program, context, registry);
                    let value = evaluate_binding_value(&reactive, registry, context)?;
                    let value = f64::from_hks_value(&value)
                        .map_err(|error| UiVmError::Invalid(error.to_string()))?;
                    (value, Some(reactive))
                }
            };
            Ok(ScreenNode::Bar(BarNode {
                value: finite_f32(value, "progress value")
                    .map_err(|error| UiVmError::Invalid(error.to_string()))?,
                binding: None,
                reactive_value: reactive,
                min,
                max,
                width: draft.layout.width.and_then(|l| l.as_px()).unwrap_or(320.0),
                height: draft.layout.height.and_then(|l| l.as_px()).unwrap_or(18.0),
                background: None,
                fill: None,
                border: None,
                layout: draft.layout,
            }))
        }
        UiDraftKind::Scrollable(axis) => {
            let origin = draft
                .content
                .as_ref()
                .and_then(|content| crate::ui::UiNodeOrigin::of(content.0.value()));
            let child_handles = closure_children(draft.content, program, registry, context)?;
            let children = child_handles
                .into_iter()
                .map(|child| materialize_node(child, program, registry, context, textures))
                .collect::<Result<Vec<_>, _>>()?;
            // P0-1 / P1-1: Reject `.weight` on direct children of `scroll` along its unbounded scroll axis.
            for child in &children {
                if child.layout().weight.is_some() {
                    return Err(UiVmError::Invalid(format!(
                        "weight cannot be used on a direct child of a {} scroll container",
                        match axis {
                            Axis::Vertical => "vertical",
                            Axis::Horizontal => "horizontal",
                            Axis::Both => "2D",
                        }
                    )));
                }
            }
            Ok(ScreenNode::Scrollable(ScrollableNode {
                origin,
                axis,
                children,
                speed: draft.scroll_speed,
                default_scroll_anchor: draft.default_scroll_anchor,
                drag_scroll: draft.drag_scroll,
                layout: draft.layout,
            }))
        }
        UiDraftKind::Toggle(value) => {
            let reactive_enabled = draft
                .enabled_binding
                .as_ref()
                .map(|binding| reactive_binding(binding, program, context, registry));
            let enabled = if let Some(binding) = &reactive_enabled {
                bool::from_hks_value(&evaluate_binding_value(binding, registry, context)?)
                    .map_err(|error| UiVmError::Invalid(error.to_string()))?
            } else {
                draft.enabled
            };
            if let Some(handler) = &draft.on_change {
                validate_input_handler(handler, &ScriptType::Bool, program)?;
            }
            let (value, reactive_value) = input_value(value, program, registry, context)?;
            let value = bool::from_hks_value(&value)
                .map_err(|error| UiVmError::Invalid(error.to_string()))?;
            let normal_handles = closure_children(draft.content, program, registry, context)?;
            let checked_handles = closure_children(draft.checked, program, registry, context)?;
            let [normal_handle] = normal_handles.as_slice() else {
                return Err(UiVmError::Invalid(
                    "toggle content must produce exactly one image node".into(),
                ));
            };
            let normal = materialize_node(*normal_handle, program, registry, context, textures)?;
            let ScreenNode::Image(mut unchecked) = normal else {
                return Err(UiVmError::Invalid(
                    "toggle content must produce image(...)".into(),
                ));
            };
            let mut checked = match checked_handles.as_slice() {
                [] => unchecked.clone(),
                [handle] => {
                    let checked = materialize_node(*handle, program, registry, context, textures)?;
                    let ScreenNode::Image(checked) = checked else {
                        return Err(UiVmError::Invalid(
                            "checked content must produce image(...)".into(),
                        ));
                    };
                    checked
                }
                _ => {
                    return Err(UiVmError::Invalid(
                        "checked content must produce at most one image node".into(),
                    ));
                }
            };
            let visual_hover = [unchecked.layout.on_hover_change.take(), checked.layout.on_hover_change.take()];
            unchecked.layout.on_hover_change = draft.layout.on_hover_change;
            Ok(ScreenNode::Toggle(ToggleNode {
                enabled,
                reactive_enabled,
                unchecked,
                checked,
                visual_hover,
                value,
                reactive_value,
                on_change: draft
                    .on_change
                    .map(|handler| ui_callback(handler, program, context)),
            }))
        }
        UiDraftKind::ChoiceOptions(renderer) => {
            let arity =
                callable_signature(&renderer, program).map(|signature| signature.parameters.len());
            if !matches!(arity, Some(2 | 3)) {
                return Err(UiVmError::Invalid("choiceOptions requires (index: Int, label: String) or (index: Int, label: String, parameters: T)".into()));
            }
            let parameters = context
                .values
                .story_values()
                .get("choice")
                .and_then(|choice| match choice {
                    StoredValue::Map(fields) => fields.get("parameters"),
                    _ => None,
                })
                .and_then(|value| match value {
                    StoredValue::Map(values) => Some(values.clone()),
                    _ => None,
                });
            let enabled = context
                .values
                .story_values()
                .get("choice")
                .and_then(|choice| match choice {
                    StoredValue::Map(fields) => fields.get("enabled"),
                    _ => None,
                })
                .and_then(|value| match value {
                    StoredValue::Array(values) => Some(values.clone()),
                    _ => None,
                });
            let options = context
                .values
                .story_values()
                .get("choice")
                .and_then(|choice| match choice {
                    StoredValue::Map(fields) => fields.get("options"),
                    _ => None,
                })
                .and_then(|options| match options {
                    StoredValue::Array(options) => Some(options.clone()),
                    _ => None,
                })
                .ok_or_else(|| {
                    UiVmError::Invalid(
                        "choiceOptions requires the engine-owned choice.options model".into(),
                    )
                })?;
            let mut children = Vec::with_capacity(options.len());
            for (index, option) in options.into_iter().enumerate() {
                let StoredValue::String(label) = option else {
                    return Err(UiVmError::Invalid(
                        "choice.options entries must be strings".into(),
                    ));
                };
                let mut arguments = vec![Value::Int(index as i64), Value::String(label)];
                if arity == Some(3) {
                    let value = parameters.as_ref().and_then(|values| values.get(&index.to_string()))
                        .ok_or_else(|| UiVmError::Invalid(format!("choice option {index} is missing .params(value), required by its three-parameter UI renderer")))?;
                    arguments.push(stored_to_hks(value));
                }
                let rendered = closure_children_with_args(
                    renderer.clone(),
                    arguments,
                    program,
                    registry,
                    context,
                )?;
                if rendered.len() != 1 {
                    return Err(UiVmError::Invalid(
                        "choice option renderer must return exactly one UiNode".into(),
                    ));
                }
                let mut node = materialize_node_inner(
                    rendered[0],
                    crate::ui::ButtonParentAxisConstraint::Column,
                    program,
                    registry,
                    context,
                    textures,
                )?;
                if enabled.as_ref().and_then(|values| values.get(index))
                    == Some(&StoredValue::Bool(false))
                {
                    disable_choice_buttons(&mut node);
                }
                children.push(node);
            }
            if draft.layout.align.is_none() {
                draft.layout.align = Some(Align::Stretch);
            }
            validate_flex_children_weights(&children, false)?;
            Ok(ScreenNode::Column(ContainerNode {
                layout: draft.layout,
                children,
            }))
        }
        UiDraftKind::Column | UiDraftKind::Row => {
            let row = matches!(draft.kind, UiDraftKind::Row);
            let child_parent = if row {
                crate::ui::ButtonParentAxisConstraint::Row
            } else {
                crate::ui::ButtonParentAxisConstraint::Column
            };
            let child_handles = closure_children(draft.content, program, registry, context)?;
            let children = child_handles
                .into_iter()
                .map(|child| {
                    materialize_node_inner(child, child_parent, program, registry, context, textures)
                })
                .collect::<Result<Vec<_>, _>>()?;
            validate_flex_children_weights(&children, row)?;
            let container = ContainerNode {
                layout: draft.layout,
                children,
            };
            Ok(if row {
                ScreenNode::Row(container)
            } else {
                ScreenNode::Column(container)
            })
        }
        UiDraftKind::Button(_) => {
            materialize_button(draft, parent, program, registry, context, textures)
        }
    }
}

fn materialize_button_state(
    content: Option<UiVoidCallable>,
    state: &str,
    program: &hiraku_script::LinkedProgram,
    registry: &NativeRegistry<UiVmContext>,
    context: &mut UiVmContext,
    textures: &TextureCatalog,
) -> Result<Option<ScreenNode>, UiVmError> {
    let Some(content) = content else {
        return Ok(None);
    };
    let handles = closure_children(Some(content), program, registry, context)?;
    if handles.is_empty() && state == "hovered" {
        return Ok(None);
    }
    let [handle] = handles.as_slice() else {
        return Err(UiVmError::Invalid(format!(
            "{state} content must produce exactly one node"
        )));
    };
    materialize_node(*handle, program, registry, context, textures).map(Some)
}

// Keep the large button variants out of every recursive container stack frame.
#[inline(never)]
fn materialize_button(
    mut draft: UiDraft,
    parent: crate::ui::ButtonParentAxisConstraint,
    program: &hiraku_script::LinkedProgram,
    registry: &NativeRegistry<UiVmContext>,
    context: &mut UiVmContext,
    textures: &TextureCatalog,
) -> Result<ScreenNode, UiVmError> {
    let UiDraftKind::Button(value) = draft.kind else {
        unreachable!("button materializer requires a button draft");
    };
    if let Some(handler) = &draft.on_pressed_change {
        validate_input_handler(handler, &ScriptType::Bool, program)?;
        draft.layout.on_pressed_change =
            Some(Box::new(ui_callback(handler.clone(), program, context)));
    }
    let on_click = draft
        .on_click
        .map(|closure| ui_callback(closure.0, program, context));
    let (enabled, reactive_enabled) = if let Some(binding) = &draft.enabled_binding {
        let reactive = reactive_binding(binding, program, context, registry);
        let value = evaluate_binding_value(&reactive, registry, context)?;
        let enabled =
            bool::from_hks_value(&value).map_err(|error| UiVmError::Invalid(error.to_string()))?;
        (enabled, Some(reactive))
    } else {
        (draft.enabled, None)
    };
    let normal_handles = closure_children(draft.content, program, registry, context)?;
    let normal = if normal_handles.is_empty() && draft.button_background_texture.is_some() {
        ScreenNode::Spacer(SpacerNode {
            size: Some(0.0),
            layout: Default::default(),
        })
    } else if normal_handles.len() != 1 {
        return Err(UiVmError::Invalid(format!(
            "button content must produce exactly one UI node, got {}",
            normal_handles.len()
        )));
    } else {
        materialize_node(normal_handles[0], program, registry, context, textures)?
    };
    let hovered = materialize_button_state(
        draft.hovered,
        "hovered",
        program,
        registry,
        context,
        textures,
    )?;
    let pressed = materialize_button_state(
        draft.pressed,
        "pressed",
        program,
        registry,
        context,
        textures,
    )?;
    let has_button_chrome = draft.layout.surface.is_some()
        || draft.hovered_surface.is_some()
        || draft.layout.border_width.is_some()
        || draft.layout.padding != [0.0; 4]
        || draft.layout.radius.is_some();
    // P1-6: Never collapse a child `image(...)` that declares its own sizing,
    // reactive dimensions, positioning, spacing, or transform layout into the
    // outer button. Keeping a distinct interaction box and content subtree lets
    // e.g. `button { image("icon").size(32, 32) }.weight(1)` validate flex
    // ownership on the button independently and preserves child reactive dims.
    let image_has_own_layout = |layout: &ScreenLayout| {
        layout.width.is_some()
            || layout.height.is_some()
            || layout.reactive_width.is_some()
            || layout.reactive_height.is_some()
            || layout.min_width.is_some()
            || layout.min_height.is_some()
            || layout.max_width.is_some()
            || layout.max_height.is_some()
            || layout.aspect_ratio.is_some()
            || layout.positioned
            || layout.reactive_position_x.is_some()
            || layout.reactive_position_y.is_some()
            || layout.weight.is_some()
            || layout.align_self.is_some()
            || layout.place.is_some()
            || layout.padding != [0.0; 4]
            || layout.border_width.is_some()
            || layout.radius.is_some()
            || layout.surface.is_some()
            || layout.offset != [0.0, 0.0]
            || layout.rotation != 0.0
            || layout.z_index.is_some()
            || layout.clip
            || layout.safe_area
            || layout.hover_offset.is_some()
            || layout.hover_active
            || layout.reactive_hover_active.is_some()
            || layout.hover_brightness.is_some()
            || layout.opacity.is_some()
            || layout.reactive_opacity.is_some()
            || layout.hidden
            || layout.visible_binding.is_some()
            || layout.reactive_visibility.is_some()
            || layout.animation.is_some()
            || layout.phase_animation.is_some()
    };
    let compact_image = |node: &ScreenNode| {
        matches!(node, ScreenNode::Image(image) if !image_has_own_layout(&image.layout)
            && image.layout.on_hover_change.is_none()
            && (image.placeholder.is_none() || (image.layout.shader.is_none() && image.layout.track.is_none() && image.layout.keyframes.is_empty())))
    };
    let image_states = !has_button_chrome
        && compact_image(&normal)
        && hovered.as_ref().is_none_or(compact_image)
        && pressed.as_ref().is_none_or(compact_image);
    // R2-P1-3: Evaluate per-axis definite and non-zero sizing constraints using
    // the button's actual flex/root parent context, positive `.minSize(...)`, and
    // already-resolved reactive dimensions (never treating reactive `.fit` as definite).
    let button_sizing = crate::ui::ButtonAxisSizing::from_layout(&draft.layout);
    if !image_states {
        let child_layout = normal.layout();
        if child_layout.positioned {
            let (nonzero_w, nonzero_h) = button_sizing.nonzero_for_positioned(parent);
            if !nonzero_w || !nonzero_h {
                return Err(UiVmError::Invalid(
                    "positioned content inside an unsized button collapses the button hit box to 0x0; move .position(...) and .size(...) onto the outer button".into(),
                ));
            }
        } else {
            let (definite_w, definite_h) = button_sizing.effective_definite(parent);
            if !definite_w
                && matches!(child_layout.width, Some(crate::ui::Length::Fill | crate::ui::Length::Pct(_)))
            {
                return Err(UiVmError::Invalid(
                    "percentage or .fill() width on button content requires an explicit width on the button (circular intrinsic sizing)".into(),
                ));
            }
            if !definite_h
                && matches!(child_layout.height, Some(crate::ui::Length::Fill | crate::ui::Length::Pct(_)))
            {
                return Err(UiVmError::Invalid(
                    "percentage or .fill() height on button content requires an explicit height on the button (circular intrinsic sizing)".into(),
                ));
            }
        }
    }
    let has_states = hovered.is_some() || pressed.is_some();
    let value = if matches!(&value, Value::Null | Value::Unit) {
        None
    } else {
        Some(stored_value(value)?)
    };
    match normal {
        ScreenNode::Image(image) if image_states => {
            let mut pressed = pressed.and_then(|node| match node {
                ScreenNode::Image(image) => Some(image),
                _ => None,
            });
            let (hovered_texture, hovered_layout, hovered_placeholder) = match hovered {
                Some(ScreenNode::Image(image)) => (Some(image.texture), Some(image.layout), image.placeholder),
                _ => (None, None, None),
            };
            let placeholders = [
                image.placeholder,
                hovered_placeholder,
                pressed.as_mut().and_then(|image| image.placeholder.take()),
            ];
            let mut layout = image_button_layout(image.layout, &draft.layout);
            layout.on_hover_change = draft.layout.on_hover_change.take();
            layout.on_pressed_change = draft.layout.on_pressed_change.take();
            Ok(ScreenNode::ImageButton(ScreenImageButtonNode {
                placeholders: placeholders
                    .iter()
                    .any(Option::is_some)
                    .then(|| Box::new(placeholders)),
                pressed_texture: pressed.as_ref().map(|image| image.texture.clone()),
                pressed_layout: pressed
                    .map(|image| image_button_layout(image.layout, &draft.layout)),
                texture: image.texture,
                hovered_texture,
                hovered_layout: hovered_layout
                    .map(|layout| image_button_layout(layout, &draft.layout)),
                hover_scale: draft.hover_scale,
                press_scale: draft.press_scale,
                value,
                on_click,
                enabled,
                enabled_binding: None,
                reactive_enabled,
                hovered_when_disabled: draft.hovered_when_disabled,
                layout,
            }))
        }
        normal => {
            let mut layout = draft.layout;
            // R2-P2-4: Only compact a plain text child into the button's synthetic
            // label when it carries NO own layout, positioning, transform, chrome,
            // visibility, or interaction attributes. Destructure `ScreenLayout`
            // exhaustively so future layout fields cannot silently be dropped.
            let text_layout_is_neutral = |l: &ScreenLayout| -> bool {
                let ScreenLayout {
                    width,
                    height,
                    min_width,
                    min_height,
                    max_width,
                    max_height,
                    aspect_ratio,
                    weight,
                    padding,
                    gap,
                    align,
                    justify,
                    align_self,
                    content_align,
                    place,
                    positioned,
                    position_x,
                    position_y,
                    position_anchor,
                    offset,
                    z_index,
                    reactive_width,
                    reactive_height,
                    reactive_position_x,
                    reactive_position_y,
                    clip,
                    safe_area,
                    content_fit,
                    surface,
                    background_texture,
                    border_width,
                    border_color,
                    radius,
                    text_underline,
                    line_height: _,
                    on_pressed_change,
                    on_hover_change,
                    hover_brightness,
                    keyframes,
                    repeat_keyframes,
                    track,
                    shader,
                    rotation,
                    font_family: _,
                    text_reveal,
                    reactive_text_reveal,
                    image_tint,
                    text_shadow: _,
                    text_fit,
                    flip_x,
                    hover_offset,
                    hover_active,
                    reactive_hover_active,
                    hidden,
                    opacity,
                    reactive_opacity,
                    visible_binding,
                    reactive_visibility,
                    animation,
                    phase_animation,
                } = l;
                width.is_none()
                    && height.is_none()
                    && min_width.is_none()
                    && min_height.is_none()
                    && max_width.is_none()
                    && max_height.is_none()
                    && aspect_ratio.is_none()
                    && weight.is_none()
                    && *padding == [0.0; 4]
                    && *gap == 0.0
                    && align.is_none()
                    && justify.is_none()
                    && align_self.is_none()
                    && content_align.is_none()
                    && place.is_none()
                    && !*positioned
                    && position_x.is_none()
                    && position_y.is_none()
                    && *position_anchor == crate::ui::Anchor::default()
                    && *offset == [0.0, 0.0]
                    && z_index.is_none()
                    && reactive_width.is_none()
                    && reactive_height.is_none()
                    && reactive_position_x.is_none()
                    && reactive_position_y.is_none()
                    && !*clip
                    && !*safe_area
                    && *content_fit == crate::ui::ContentFit::default()
                    && surface.is_none()
                    && background_texture.is_none()
                    && border_width.is_none()
                    && border_color.is_none()
                    && radius.is_none()
                    && text_underline.is_none()
                    && on_pressed_change.is_none()
                    && on_hover_change.is_none()
                    && hover_brightness.is_none()
                    && keyframes.is_empty()
                    && !*repeat_keyframes
                    && track.is_none()
                    && shader.is_none()
                    && *rotation == 0.0
                    && text_reveal.is_none()
                    && reactive_text_reveal.is_none()
                    && image_tint.is_none()
                    && !*text_fit
                    && !*flip_x
                    && hover_offset.is_none()
                    && !*hover_active
                    && reactive_hover_active.is_none()
                    && !*hidden
                    && opacity.is_none()
                    && reactive_opacity.is_none()
                    && visible_binding.is_none()
                    && reactive_visibility.is_none()
                    && animation.is_none()
                    && phase_animation.is_none()
            };
            let (text, size, align, children, text_color) = match normal {
                content if has_states => (String::new(), 16.0, None, vec![content], None),
                ScreenNode::Text(mut text)
                    if text.reactive_text.is_some()
                        || text.binding.is_some()
                        || !text_layout_is_neutral(&text.layout) =>
                {
                    text.align = text.align.or(draft.text_align);
                    (
                        text.text.clone(),
                        text.size,
                        text.align,
                        vec![ScreenNode::Text(text)],
                        None,
                    )
                }
                ScreenNode::Text(text) => {
                    layout.line_height = text.layout.line_height;
                    layout.text_shadow = layout.text_shadow.or(text.layout.text_shadow);
                    layout.font_family = layout.font_family.or(text.layout.font_family);
                    (
                        text.text,
                        text.size,
                        text.align.or(draft.text_align),
                        Vec::new(),
                        text.color,
                    )
                }
                content => (String::new(), 16.0, None, vec![content], None),
            };
            // P1-2: Unified transparent, 0-padding, borderless button box unless explicitly styled.
            let surface = layout.surface;
            let hovered_bg = draft.hovered_surface.or(surface).unwrap_or([0.0; 4]);
            let border = layout.border_color.unwrap_or([0.0; 4]);
            let border_width = layout.border_width.unwrap_or(0.0);
            let radius = layout.radius.unwrap_or(0.0);
            Ok(ScreenNode::Button(ButtonNode {
                hovered_when_disabled: draft.hovered_when_disabled,
                children,
                hovered_content: hovered.map(Box::new),
                pressed_content: pressed.map(Box::new),
                text,
                value,
                on_click,
                enabled,
                enabled_binding: None,
                reactive_enabled,
                size,
                color: text_color,
                hovered_color: None,
                pressed_color: None,
                insensitive_color: None,
                background: Some(surface.unwrap_or([0.0; 4])),
                border: Some(border),
                hovered_background: Some(hovered_bg),
                pressed_background: Some(hovered_bg),
                background_texture: draft
                    .button_background_texture
                    .as_deref()
                    .map(|name| resolve_texture(textures, name))
                    .transpose()?,
                hovered_background_texture: draft
                    .button_hovered_background_texture
                    .as_deref()
                    .map(|name| resolve_texture(textures, name))
                    .transpose()?,
                hover_scale: draft.hover_scale,
                press_scale: draft.press_scale,
                align,
                padding_x: Some(0.0),
                padding_y: Some(0.0),
                border_width: Some(border_width),
                radius: Some(radius),
                layout,
            }))
        }
    }
}

/// The compact image-button representation retains the outer button's
/// placement, sizing, transforms, and visibility. Explicit button dimensions/insets
/// override the image defaults.
fn image_button_layout(mut image: ScreenLayout, button: &ScreenLayout) -> ScreenLayout {
    if button.width.is_some() {
        image.width = button.width;
        image.reactive_width = None;
    }
    if button.height.is_some() {
        image.height = button.height;
        image.reactive_height = None;
    }
    if button.reactive_width.is_some() {
        image.reactive_width = button.reactive_width.clone();
    }
    if button.reactive_height.is_some() {
        image.reactive_height = button.reactive_height.clone();
    }
    if button.positioned {
        image.positioned = true;
        if button.position_x.is_some() {
            image.position_x = button.position_x;
            image.reactive_position_x = None;
        }
        if button.position_y.is_some() {
            image.position_y = button.position_y;
            image.reactive_position_y = None;
        }
        image.position_anchor = button.position_anchor;
    }
    if button.reactive_position_x.is_some() {
        image.reactive_position_x = button.reactive_position_x.clone();
    }
    if button.reactive_position_y.is_some() {
        image.reactive_position_y = button.reactive_position_y.clone();
    }
    image.min_width = button.min_width.or(image.min_width);
    image.min_height = button.min_height.or(image.min_height);
    image.max_width = button.max_width.or(image.max_width);
    image.max_height = button.max_height.or(image.max_height);
    image.aspect_ratio = button.aspect_ratio.or(image.aspect_ratio);
    image.weight = button.weight.or(image.weight);
    image.align_self = button.align_self.or(image.align_self);
    image.place = button.place.or(image.place);
    if button.offset != [0.0, 0.0] {
        image.offset = button.offset;
    }
    image.z_index = button.z_index.or(image.z_index);
    if button.rotation != 0.0 {
        image.rotation = button.rotation;
    }
    image.hover_offset = button.hover_offset.or(image.hover_offset);
    if button.hover_active {
        image.hover_active = true;
    }
    if button.reactive_hover_active.is_some() {
        image.reactive_hover_active = button.reactive_hover_active.clone();
    }
    image.animation = button.animation.or(image.animation);
    if button.phase_animation.is_some() {
        image.phase_animation = button.phase_animation.clone();
    }
    image.hover_brightness = button.hover_brightness.or(image.hover_brightness);
    image.hidden |= button.hidden;
    if button.visible_binding.is_some() {
        image.visible_binding = button.visible_binding.clone();
    }
    if button.reactive_visibility.is_some() {
        image.reactive_visibility = button.reactive_visibility.clone();
    }
    image.clip |= button.clip;
    image.opacity = button.opacity.or(image.opacity);
    if button.reactive_opacity.is_some() {
        image.reactive_opacity = button.reactive_opacity.clone();
    }
    image
}

fn stored_value(value: Value) -> Result<StoredValue, UiVmError> {
    match value {
        Value::Bool(value) => Ok(StoredValue::Bool(value)),
        Value::Int(value) => Ok(StoredValue::Int(value)),
        Value::UInt(value) => Ok(StoredValue::UInt(value)),
        Value::Number(value) => Ok(StoredValue::Float(value)),
        Value::Duration(value) => Ok(StoredValue::Duration(value)),
        Value::String(value) | Value::Symbol(value) => Ok(StoredValue::String(value)),
        Value::List(values) | Value::Tuple(values) => values
            .into_iter()
            .map(stored_value)
            .collect::<Result<Vec<_>, _>>()
            .map(StoredValue::Array),
        Value::Map(values) => values
            .into_iter()
            .map(|(key, value)| Ok((key, stored_value(value)?)))
            .collect::<Result<BTreeMap<_, _>, _>>()
            .map(StoredValue::Map),
        _ => Err(UiVmError::Invalid(
            "button values must be persistable HKS values".into(),
        )),
    }
}

pub(crate) fn resolve_texture(
    textures: &TextureCatalog,
    name: &str,
) -> Result<ScreenTexture, UiVmError> {
    if let Some(slot) = name.strip_prefix("save-thumbnail://") {
        hiraku_storage::validate_key(slot).map_err(|e| UiVmError::Invalid(e.to_string()))?;
        return Ok(ScreenTexture {
            path: name.into(),
            rect: None,
        });
    }
    let texture = textures
        .resolve(name)
        .ok_or_else(|| UiVmError::Invalid(format!("texture `{name}` is not defined")))?;
    Ok(ScreenTexture {
        path: texture.path.clone(),
        rect: texture.rect,
    })
}
