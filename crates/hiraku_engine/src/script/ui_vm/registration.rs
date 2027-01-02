use crate::script::animation::{AnimationPhase, AnimationSpec, register_animation_api};
use crate::script::navigation::NavigationResetValue;
use crate::script::ui::UiContext;
use crate::script::ui_vm::{UiEffectHandle, UiTransition, UiVmContext, audio};
use crate::state::StoredValue;
use crate::ui::{Align, Anchor, Axis, ContentFit, Dim, Justify, Length, UiEffect, UiViewport};
use hiraku_script::native::{
    FromHksValue, IntoHksValue, NativeError, NativeRegistry,
};
use hiraku_script::{ScriptType, Value};
use std::collections::BTreeMap;

#[hiraku_script::hks_module(effect = effect)]
mod native_ui {
    use crate::{
        script::{
            animation::{AnimationPhase, AnimationSpec},
            ui_vm::{
                UiDraft, UiDraftKind, UiInputCallable, UiNodeHandle, UiScalarCallable,
                UiTimingTarget, UiTransition, UiVmContext, UiVoidCallable,
                registration::{
                    color_component, finite_f32, non_negative, positive, resolve_ui_asset_path,
                    validate_phase_animation,
                },
            },
        },
        ui::{
            Align, Anchor, Axis, ContentFit, Dim, Justify, Length, ScreenTexture,
            UiPhaseAnimation, UiViewport,
        },
    };
    use hiraku_script::{
        ScriptDuration, TextTemplate, Value,
        native::{FromHksValue, HksBindable, HksCallable, IntoHksValue, NativeError},
    };

    #[hks(name = "__uiBox")]
    fn ui_box(
        context: &mut UiVmContext,
        content: UiVoidCallable,
    ) -> Result<UiNodeHandle, NativeError> {
        Ok(context.insert(UiDraft::new(UiDraftKind::Box, Some(content))))
    }

    #[hks(name = "__uiColumn")]
    fn ui_column(
        context: &mut UiVmContext,
        content: UiVoidCallable,
    ) -> Result<UiNodeHandle, NativeError> {
        Ok(context.insert(UiDraft::new(UiDraftKind::Column, Some(content))))
    }

    #[hks(name = "__uiRow")]
    fn ui_row(
        context: &mut UiVmContext,
        content: UiVoidCallable,
    ) -> Result<UiNodeHandle, NativeError> {
        Ok(context.insert(UiDraft::new(UiDraftKind::Row, Some(content))))
    }

    #[hks(name = "__uiGrid")]
    fn ui_grid(
        context: &mut UiVmContext,
        columns: i64,
        content: UiVoidCallable,
    ) -> Result<UiNodeHandle, NativeError> {
        if columns < 1 || columns > u16::MAX as i64 {
            return Err(NativeError::message(
                "grid requires a positive column count (>= 1)",
            ));
        }
        Ok(context.insert(UiDraft::new(
            UiDraftKind::Grid(columns as u16),
            Some(content),
        )))
    }

    #[hks(name = "__uiScroll")]
    fn ui_scroll(
        context: &mut UiVmContext,
        axis: Axis,
        content: UiVoidCallable,
    ) -> Result<UiNodeHandle, NativeError> {
        Ok(context.insert(UiDraft::new(
            UiDraftKind::Scrollable(axis),
            Some(content),
        )))
    }

    #[hks(name = "toggle", label = "Toggle", category = "Widgets", role = "contentBuilder")]
    fn ui_toggle(
        context: &mut UiVmContext,
        #[hks(label = "Value")] value: HksBindable<bool>,
        #[hks(label = "Content", role = "contentBuilder")] content: UiVoidCallable,
    ) -> Result<UiNodeHandle, NativeError> {
        Ok(context.insert(UiDraft::new(UiDraftKind::Toggle(value), Some(content))))
    }

    #[hks(name = "choiceOptions", label = "Choice Options", category = "Widgets", role = "contentBuilder")]
    fn ui_choice_options(
        context: &mut UiVmContext,
        #[hks(label = "Renderer", role = "contentBuilder")] renderer: HksCallable,
    ) -> Result<UiNodeHandle, NativeError> {
        Ok(context.insert(UiDraft::new(UiDraftKind::ChoiceOptions(renderer), None)))
    }

    #[hks(name = "checkbox", label = "Checkbox", category = "Widgets")]
    fn checkbox(
        context: &mut UiVmContext,
        #[hks(label = "Checked")] value: HksBindable<bool>,
    ) -> Result<UiNodeHandle, NativeError> {
        Ok(context.insert(UiDraft::new(UiDraftKind::Checkbox(value), None)))
    }

    #[hks(name = "slider", label = "Slider", category = "Widgets")]
    fn slider(
        context: &mut UiVmContext,
        #[hks(label = "Value")] value: HksBindable<f64>,
        #[hks(label = "Min")] min: f64,
        #[hks(label = "Max")] max: f64,
    ) -> Result<UiNodeHandle, NativeError> {
        if !min.is_finite() || !max.is_finite() || min >= max {
            return Err(NativeError::message("slider requires finite min < max"));
        }
        Ok(context.insert(UiDraft::new(UiDraftKind::Slider(value, min, max, false), None)))
    }

    #[hks(name = "vertical", receiver)]
    fn slider_vertical(
        context: &mut UiVmContext,
        node: UiNodeHandle,
    ) -> Result<UiNodeHandle, NativeError> {
        let UiDraftKind::Slider(_, _, _, vertical) = &mut context.node_mut(node)?.kind else {
            return Err(NativeError::message("vertical requires a slider"));
        };
        *vertical = true;
        Ok(node)
    }

    #[hks(name = "skin", receiver, label = "Slider Skin", fluent(group = "Appearance", order = 48))]
    fn slider_skin(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Track", asset = "texture")] track: Option<String>,
        #[hks(label = "Fill", asset = "texture")] fill: Option<String>,
        #[hks(label = "Thumb", asset = "texture")] thumb: String,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context
            .nodes
            .get_mut(&node.0)
            .ok_or_else(|| NativeError::message("unknown UI node"))?;
        if !matches!(draft.kind, UiDraftKind::Slider(..)) {
            return Err(NativeError::message("skin requires a slider"));
        }
        draft.slider_skin = Some((track, fill, thumb));
        Ok(node)
    }

    #[hks(name = "textInput")]
    fn text_input(
        context: &mut UiVmContext,
        value: HksBindable<String>,
    ) -> Result<UiNodeHandle, NativeError> {
        Ok(context.insert(UiDraft::new(UiDraftKind::TextInput(value), None)))
    }

    #[hks(name = "placeholder", receiver)]
    fn placeholder(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        text: String,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        if !matches!(draft.kind, UiDraftKind::TextInput(_) | UiDraftKind::Image(_)) {
            return Err(NativeError::message("placeholder requires textInput or image"));
        }
        draft.placeholder = Some(text);
        Ok(node)
    }

    #[hks(name = "onChange", receiver, effect = event_handler)]
    fn on_change(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        handler: UiInputCallable,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        if !matches!(
            draft.kind,
            UiDraftKind::Toggle(_)
                | UiDraftKind::Checkbox(_)
                | UiDraftKind::Slider(..)
                | UiDraftKind::TextInput(_)
        ) {
            return Err(NativeError::message("onChange requires an input widget"));
        }
        draft.on_change = Some(handler.0);
        Ok(node)
    }

    #[hks(name = "viewport", receiver, label = "Viewport", fluent(group = "Mount", order = 5))]
    fn ui_viewport(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Viewport")] value: UiViewport,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        draft.mark_root_metadata("viewport");
        draft.viewport = value;
        Ok(node)
    }

    #[hks(name = "safeArea", receiver, label = "Safe Area", fluent(group = "Layout", order = 29))]
    fn ui_safe_area(
        context: &mut UiVmContext,
        node: UiNodeHandle,
    ) -> Result<UiNodeHandle, NativeError> {
        context.node_mut(node)?.layout.safe_area = true;
        Ok(node)
    }

    #[hks(name = "pauseTimers", receiver)]
    fn pause_timers(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        paused: bool,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        draft.mark_root_metadata("pauseTimers");
        draft.timers_paused = paused;
        Ok(node)
    }

    #[hks(name = "transition", receiver)]
    fn transition(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        _transition: UiTransition,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        draft.mark_root_metadata("transition");
        draft.timing_target = UiTimingTarget::ScreenTransition;
        Ok(node)
    }

    #[hks(name = "contentTransition", receiver)]
    fn content_transition(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        _transition: UiTransition,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        draft.mark_root_metadata("contentTransition");
        draft.timing_target = UiTimingTarget::ContentTransition;
        Ok(node)
    }

    #[hks(name = "hoverMask", receiver)]
    fn hover_mask(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        rects: Vec<crate::ui::UiHoverRect>,
    ) -> Result<UiNodeHandle, NativeError> {
        let mask = rects.into_iter().map(|crate::ui::UiHoverRect::Rect(x, y, w, h)| {
            let min = bevy::math::Vec2::new(x as f32, y as f32);
            let max = bevy::math::Vec2::new((x + w) as f32, (y + h) as f32);
            if !min.is_finite() || !max.is_finite() || !max.cmpgt(min).all() {
                return Err(NativeError::message("hoverMask rectangles require finite bounds and positive extents"));
            }
            Ok(bevy::math::Rect { min, max })
        }).collect::<Result<std::sync::Arc<[_]>, _>>()?;
        context.node_mut(node)?.hover_mask = Some(mask);
        Ok(node)
    }

    #[hks(name = "hoverBrightness", receiver, label = "Hover Brightness", fluent(group = "Interaction", order = 70))]
    fn hover_brightness(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Factor", subtype = "multiplier", range(0.0, 4.0, step = 0.05, soft_min = 0.5, soft_max = 2.0, decimals = 2), seed = 1.1)] factor: f64,
    ) -> Result<UiNodeHandle, NativeError> {
        if !factor.is_finite() || !(0.0..=4.0).contains(&factor) {
            return Err(NativeError::message("hover brightness must be within 0..4"));
        }
        context.node_mut(node)?.layout.hover_brightness = Some(factor as f32);
        Ok(node)
    }

    #[hks(name = "keyframes", receiver)]
    fn keyframes(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        frames: Vec<crate::ui::UiKeyframe>,
    ) -> Result<UiNodeHandle, NativeError> {
        if !crate::scene::ui_keyframes::validate(&frames) {
            return Err(NativeError::message(
                "keyframes require increasing non-negative times, finite rectangles and alpha in 0..1",
            ));
        }
        let layout = &mut context.node_mut(node)?.layout;
        if layout.repeat_keyframes && crate::scene::ui_keyframes::end_time(&frames) == 0.0 {
            return Err(NativeError::message("repeating keyframes need a positive end time"));
        }
        layout.keyframes = frames;
        Ok(node)
    }

    #[hks(name = "repeatKeyframes", receiver)]
    fn repeat_keyframes(
        context: &mut UiVmContext,
        node: UiNodeHandle,
    ) -> Result<UiNodeHandle, NativeError> {
        let layout = &mut context.node_mut(node)?.layout;
        let external_only = layout.keyframes.is_empty() && layout.track.is_some();
        if !external_only && crate::scene::ui_keyframes::end_time(&layout.keyframes) == 0.0 {
            return Err(NativeError::message("repeatKeyframes requires a track or keyframes with a positive end time"));
        }
        layout.repeat_keyframes = true;
        Ok(node)
    }

    #[hks(name = "track", receiver)]
    fn track(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        path: String,
        name: String,
    ) -> Result<UiNodeHandle, NativeError> {
        if name.is_empty() || path.is_empty() {
            return Err(NativeError::message(
                "track requires a non-empty asset path and track name",
            ));
        }
        let path = resolve_ui_asset_path(context.navigation_origin.as_deref(), &path)?;
        let draft = context.node_mut(node)?;
        if !matches!(draft.kind, UiDraftKind::Image(_)) {
            return Err(NativeError::message("track requires an image node"));
        }
        draft.layout.track = Some(crate::ui::UiTrackReference { path, name });
        Ok(node)
    }

    /// Read-only collection size; the registry preserves the element type.
    #[hks(raw, effect = pure)]
    fn count(
        _context: &mut UiVmContext,
        call: &hiraku_script::BuiltinCall,
    ) -> Result<Value, NativeError> {
        let [argument] = call.arguments.as_slice() else {
            return Err(NativeError::message("count expects one list"));
        };
        let Value::List(values) = &argument.value else {
            return Err(NativeError::message("count expects a list"));
        };
        i64::try_from(values.len())
            .map(Value::Int)
            .map_err(|_| NativeError::message("collection size exceeds Int range"))
    }

    #[hks(raw, effect = pure)]
    fn item(
        _context: &mut UiVmContext,
        call: &hiraku_script::BuiltinCall,
    ) -> Result<Value, NativeError> {
        let [argument, index] = call.arguments.as_slice() else {
            return Err(NativeError::message("item expects a list and an index"));
        };
        let Value::List(values) = &argument.value else {
            return Err(NativeError::message("item expects a list"));
        };
        let index = i64::from_hks_value(&index.value)?;
        // Borrow the host call's list instead of cloning every element into a
        // second Vec just to read one item (or, above, its length).
        usize::try_from(index)
            .ok()
            .and_then(|index| values.get(index))
            .cloned()
            .ok_or_else(|| NativeError::message("collection index out of bounds"))
    }

    #[hks(name = "shader", receiver)]
    fn shader(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        path: String,
        textures: Vec<String>,
        keys: Vec<crate::ui::UiShaderKeyframe>,
    ) -> Result<UiNodeHandle, NativeError> {
        if textures.len() > 3 || !crate::render::ui_quad::valid_shader_keys(&keys) {
            return Err(NativeError::message(
                "shader accepts up to three auxiliary textures and increasing finite parameter keyframes",
            ));
        }
        let path = resolve_ui_asset_path(context.navigation_origin.as_deref(), &path)?;
        let draft = context.node_mut(node)?;
        if !matches!(draft.kind, UiDraftKind::Image(_)) {
            return Err(NativeError::message("shader requires an image node"));
        }
        let custom_uniform = draft.shader_custom_uniform.clone();
        draft.layout.shader = Some(crate::ui::UiShaderSpec {
            path,
            textures,
            keys,
            blend: crate::ui::UiShaderBlend::Alpha,
            alpha_blend: crate::ui::UiShaderAlphaBlend::Inherit,
            custom_uniform,
        });
        Ok(node)
    }

    #[hks(name = "shaderParam", receiver)]
    fn ui_shader_param(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        value: Value,
    ) -> Result<UiNodeHandle, NativeError> {
        let encoded = crate::effect::std140::encode_hks_value(&value)
            .map_err(|error| NativeError::message(error.to_string()))?;
        let uniform = crate::effect::program::EffectUniform::from_bytes(encoded);
        let bytes = uniform.bytes().to_vec();
        let draft = context.node_mut(node)?;
        if !matches!(draft.kind, UiDraftKind::Image(_)) {
            return Err(NativeError::message("shaderParam requires an image node"));
        }
        draft.shader_custom_uniform = Some(bytes.clone());
        if let Some(shader) = &mut draft.layout.shader {
            shader.custom_uniform = Some(bytes);
        }
        Ok(node)
    }

    #[hks(name = "blend", receiver)]
    fn blend(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        mode: String,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        let shader = draft
            .layout
            .shader
            .as_mut()
            .ok_or_else(|| NativeError::message("blend requires shader(...) on an image"))?;
        shader.blend = match mode.as_str() {
            "alpha" => crate::ui::UiShaderBlend::Alpha,
            "multiply" => crate::ui::UiShaderBlend::Multiply,
            "additive" => crate::ui::UiShaderBlend::Additive,
            _ => {
                return Err(NativeError::message(
                    "UI shader blend must be alpha, multiply or additive",
                ));
            }
        };
        Ok(node)
    }

    #[hks(name = "alphaBlend", receiver)]
    fn alpha_blend(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        mode: String,
    ) -> Result<UiNodeHandle, NativeError> {
        let shader = context
            .node_mut(node)?
            .layout
            .shader
            .as_mut()
            .ok_or_else(|| NativeError::message("alphaBlend requires shader(...) on an image"))?;
        shader.alpha_blend = match mode.as_str() {
            "inherit" => crate::ui::UiShaderAlphaBlend::Inherit,
            "over" => crate::ui::UiShaderAlphaBlend::Over,
            "replace" => crate::ui::UiShaderAlphaBlend::Replace,
            "preserve" => crate::ui::UiShaderAlphaBlend::Preserve,
            "additive" => crate::ui::UiShaderAlphaBlend::Additive,
            _ => {
                return Err(NativeError::message(
                    "UI shader alphaBlend must be inherit, over, replace, preserve or additive",
                ));
            }
        };
        Ok(node)
    }

    /// Admit mounted overlays of one component above this modal and to its
    /// input. Accepts a UI component function reference (e.g. `@super.book_button.view`)
    /// or a component path string.
    #[hks(name = "allowOverlay", receiver, raw)]
    fn allow_overlay(
        context: &mut UiVmContext,
        call: &hiraku_script::BuiltinCall,
    ) -> Result<Value, NativeError> {
        let Some(receiver) = call.receiver.as_ref() else {
            return Err(NativeError::message(
                "allowOverlay requires a screen or canvas receiver",
            ));
        };
        let [target] = call.arguments.as_slice() else {
            return Err(NativeError::message(
                "allowOverlay expects a UI component function reference",
            ));
        };
        let node = <UiNodeHandle as hiraku_script::native::FromHksValue>::from_hks_value(receiver)?;
        let component = match &target.value {
            Value::Function { .. } => crate::script::ui_contracts::resolve_ui_function_ref(
                context.program.as_ref(),
                &target.value,
            )?,
            _ => return Err(NativeError::TypeMismatch("UI component function reference")),
        };
        let draft = context.node_mut(node)?;
        draft.mark_root_metadata("allowOverlay");
        if !draft.allowed_overlays.contains(&component) {
            draft.allowed_overlays.push(component);
        }
        Ok(node.into_hks_value())
    }

    #[hks(name = "pauseScene", receiver)]
    fn pause_scene(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        paused: bool,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        draft.mark_root_metadata("pauseScene");
        draft.pauses_scene = paused;
        Ok(node)
    }

    #[hks(name = "after", receiver, effect = event_handler)]
    fn after(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        handler: UiVoidCallable,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        draft.mark_root_metadata("after");
        draft.timing_target = UiTimingTarget::Timer(draft.timers.len());
        draft.timers.push((ScriptDuration::ZERO, handler.0));
        Ok(node)
    }

    #[hks(name = "onUpdate", receiver, effect = event_handler)]
    fn on_update(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        handler: UiScalarCallable<ScriptDuration>,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        draft.mark_root_metadata("onUpdate");
        draft.on_update = Some(handler.0);
        Ok(node)
    }

    #[hks(name = "horizontalFocus", receiver)]
    fn horizontal_focus(context: &mut UiVmContext, node: UiNodeHandle) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        draft.mark_root_metadata("horizontalFocus");
        draft.horizontal_focus = true;
        Ok(node)
    }

    #[hks(name = "confirmOnFaces", receiver)]
    fn confirm_on_faces(context: &mut UiVmContext, node: UiNodeHandle) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        draft.mark_root_metadata("confirmOnFaces");
        draft.confirm_on_faces = true;
        Ok(node)
    }

    #[hks(name = "onShortcut", receiver, effect = event_handler)]
    fn on_shortcut(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        key: String,
        handler: UiVoidCallable,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        draft.mark_root_metadata("onShortcut");
        let chord = crate::input::shortcut::Chord::parse(&key)
            .ok_or_else(|| NativeError::message(format!("unknown shortcut `{key}`")))?;
        if draft.shortcuts.iter().any(|(bound, _)| *bound == chord) {
            return Err(NativeError::message(format!("duplicate shortcut `{key}`")));
        }
        draft.shortcuts.push((chord, handler.0));
        Ok(node)
    }

    #[hks(name = "onAdvance", receiver, effect = event_handler)]
    fn on_advance(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        handler: UiVoidCallable,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        draft.mark_root_metadata("onAdvance");
        draft.on_advance = Some(handler.0);
        Ok(node)
    }

    #[hks(name = "onBack", receiver, effect = event_handler)]
    fn on_back(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        handler: UiVoidCallable,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        draft.mark_root_metadata("onBack");
        draft.on_back = Some(handler.0);
        Ok(node)
    }

    #[hks(name = "dismissible", receiver)]
    fn dismissible(
        context: &mut UiVmContext,
        node: UiNodeHandle,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        draft.mark_root_metadata("dismissible");
        draft.dismissible = true;
        Ok(node)
    }

    #[hks(name = "onTwoFingerTap", receiver, effect = event_handler)]
    fn on_two_finger_tap(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        handler: UiVoidCallable,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        draft.mark_root_metadata("onTwoFingerTap");
        draft.on_two_finger_tap = Some(handler.0);
        Ok(node)
    }

    #[hks(name = "onThreeFingerPress", receiver, effect = event_handler)]
    fn on_three_finger_press(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        handler: UiVoidCallable,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        draft.mark_root_metadata("onThreeFingerPress");
        draft.on_three_finger_press = Some(handler.0);
        Ok(node)
    }

    fn bind_swipe(context: &mut UiVmContext, node: UiNodeHandle, handler: UiVoidCallable,
                  direction: crate::input::multi_touch::Swipe) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        draft.mark_root_metadata("onSwipe");
        draft.on_swipe.get_or_insert_with(Default::default)[direction as usize] = Some(handler.0);
        Ok(node)
    }

    #[hks(name = "onSwipeUp", receiver, effect = event_handler)]
    fn swipe_up(context: &mut UiVmContext, node: UiNodeHandle, handler: UiVoidCallable) -> Result<UiNodeHandle, NativeError> {
        bind_swipe(context, node, handler, crate::input::multi_touch::Swipe::Up)
    }

    #[hks(name = "onSwipeDown", receiver, effect = event_handler)]
    fn swipe_down(context: &mut UiVmContext, node: UiNodeHandle, handler: UiVoidCallable) -> Result<UiNodeHandle, NativeError> {
        bind_swipe(context, node, handler, crate::input::multi_touch::Swipe::Down)
    }

    #[hks(name = "onSwipeLeft", receiver, effect = event_handler)]
    fn swipe_left(context: &mut UiVmContext, node: UiNodeHandle, handler: UiVoidCallable) -> Result<UiNodeHandle, NativeError> {
        bind_swipe(context, node, handler, crate::input::multi_touch::Swipe::Left)
    }

    #[hks(name = "onSwipeRight", receiver, effect = event_handler)]
    fn swipe_right(context: &mut UiVmContext, node: UiNodeHandle, handler: UiVoidCallable) -> Result<UiNodeHandle, NativeError> {
        bind_swipe(context, node, handler, crate::input::multi_touch::Swipe::Right)
    }

    #[hks(name = "onHoverChange", receiver, effect = event_handler)]
    fn on_hover_change(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        handler: UiScalarCallable<bool>,
    ) -> Result<UiNodeHandle, NativeError> {
        context.node_mut(node)?.on_hover_change = Some(handler.0);
        Ok(node)
    }

    #[hks(name = "onPressedChange", receiver, effect = event_handler)]
    fn on_pressed_change(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        handler: UiScalarCallable<bool>,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        if !matches!(draft.kind, UiDraftKind::Button(_)) {
            return Err(NativeError::message("onPressedChange requires a button"));
        }
        draft.on_pressed_change = Some(handler.0);
        Ok(node)
    }

    #[hks(name = "onCommit", receiver, effect = event_handler)]
    fn on_commit(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        handler: UiInputCallable,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        if !matches!(
            draft.kind,
            UiDraftKind::Slider(..) | UiDraftKind::TextInput(_)
        ) {
            return Err(NativeError::message(
                "onCommit requires slider or textInput",
            ));
        }
        draft.on_commit = Some(handler.0);
        Ok(node)
    }

    #[hks(name = "__uiImage")]
    fn ui_image(context: &mut UiVmContext, path: String) -> Result<UiNodeHandle, NativeError> {
        Ok(context.insert(UiDraft::new(UiDraftKind::Image(path), None)))
    }

    #[hks(name = "text")]
    fn ui_text(
        context: &mut UiVmContext,
        value: HksBindable<TextTemplate>,
    ) -> Result<UiNodeHandle, NativeError> {
        Ok(context.insert(UiDraft::new(UiDraftKind::Text(value), None)))
    }

    #[hks(name = "prefix", receiver, effect = pure)]
    fn string_prefix(
        _context: &mut UiVmContext,
        value: String,
        characters: i64,
    ) -> Result<String, NativeError> {
        let count = usize::try_from(characters)
            .map_err(|_| NativeError::message("prefix count must be nonnegative"))?;
        Ok(value.chars().take(count).collect())
    }

    #[hks(name = "reveal", receiver)]
    fn text_reveal(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        count: HksBindable<i64>,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        if !matches!(draft.kind, UiDraftKind::Text(_)) {
            return Err(NativeError::message("reveal requires text"));
        }
        match count {
            HksBindable::Value(value) => {
                draft.layout.text_reveal = Some(u32::try_from(value).map_err(|_| {
                    NativeError::message("reveal count must fit a nonnegative 32-bit integer")
                })?);
                draft.text_reveal = None;
            }
            HksBindable::Binding(binding) => draft.text_reveal = Some(binding),
        }
        Ok(node)
    }

    #[hks(name = "__uiTerm")]
    fn ui_term(context: &mut UiVmContext, id: String) -> Result<UiNodeHandle, NativeError> {
        let term = context
            .terms
            .resolve(&id)
            .ok_or_else(|| NativeError::message(format!("term `{id}` is not defined")))?;
        Ok(context.insert(UiDraft::new(UiDraftKind::Term(term), None)))
    }

    #[hks(name = "__uiButton")]
    fn ui_button(
        context: &mut UiVmContext,
        value: Option<Value>,
        content: UiVoidCallable,
    ) -> Result<UiNodeHandle, NativeError> {
        let value = value.unwrap_or(Value::Null);
        Ok(context.insert(UiDraft::new(UiDraftKind::Button(value), Some(content))))
    }

    #[hks(name = "__uiCloseRaw", raw)]
    fn close_raw(
        context: &mut UiVmContext,
        call: &hiraku_script::BuiltinCall,
    ) -> Result<Value, NativeError> {
        if !context.in_callback {
            return Err(NativeError::message(
                "modal close callback can only be called inside an event callback (such as .onClick), not during UI render",
            ));
        }
        // A modal closer is a single-shot capability bound to one modal invocation.
        if context.modal_close_consumed {
            return Ok(Value::Unit);
        }
        context.modal_close_consumed = true;
        let value = call
            .arguments
            .first()
            .map(|arg| &arg.value)
            .unwrap_or(&Value::Unit);
        let payload = crate::script::ui::UiPayload::encode(value, &context.symbols)
            .map_err(NativeError::message)?;
        Ok(context
            .insert_effect(crate::ui::UiEffect::CloseUi {
                value: payload,
                instance: context.modal_instance_id,
            })
            .into_hks_value())
    }

    #[hks(name = "__uiSpacer")]
    fn ui_spacer(
        context: &mut UiVmContext,
        size: Option<f64>,
    ) -> Result<UiNodeHandle, NativeError> {
        let size = size.map(|v| non_negative(v, "spacer size")).transpose()?;
        Ok(context.insert(UiDraft::new(UiDraftKind::Spacer(size), None)))
    }

    #[hks(name = "progress")]
    fn ui_progress(
        context: &mut UiVmContext,
        value: HksBindable<f64>,
    ) -> Result<UiNodeHandle, NativeError> {
        Ok(context.insert(UiDraft::new(
            UiDraftKind::Progress {
                value,
                min: 0.0,
                max: 1.0,
            },
            None,
        )))
    }

    // --- Sizing & Flex Modifiers ---

    #[hks(name = "size", receiver, label = "Size", preview = "localOnly", fluent(group = "Layout", order = 10))]
    fn ui_size(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Width")] width: Option<HksBindable<Dim>>,
        #[hks(label = "Height")] height: Option<HksBindable<Dim>>,
    ) -> Result<UiNodeHandle, NativeError> {
        if width.is_none() && height.is_none() {
            return Err(NativeError::message(
                "size() requires at least one of `width` or `height`",
            ));
        }
        let draft = context.node_mut(node)?;
        if let Some(width) = width {
            match width {
                HksBindable::Binding(binding) => draft.width_binding = Some(binding),
                HksBindable::Value(Dim(len)) => {
                    draft.width_binding = None;
                    draft.layout.width = Some(len.validate_size("UI width")?);
                }
            }
        }
        if let Some(height) = height {
            match height {
                HksBindable::Binding(binding) => draft.height_binding = Some(binding),
                HksBindable::Value(Dim(len)) => {
                    draft.height_binding = None;
                    draft.layout.height = Some(len.validate_size("UI height")?);
                }
            }
        }
        Ok(node)
    }

    #[hks(name = "width", receiver, label = "Width", preview = "localOnly", fluent(group = "Layout", order = 11))]
    fn ui_width(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Width")] value: HksBindable<Dim>,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        match value {
            HksBindable::Binding(binding) => draft.width_binding = Some(binding),
            HksBindable::Value(Dim(len)) => {
                draft.width_binding = None;
                draft.layout.width = Some(len.validate_size("UI width")?);
            }
        }
        Ok(node)
    }

    #[hks(name = "height", receiver, label = "Height", preview = "localOnly", fluent(group = "Layout", order = 12))]
    fn ui_height(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Height")] value: HksBindable<Dim>,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        match value {
            HksBindable::Binding(binding) => draft.height_binding = Some(binding),
            HksBindable::Value(Dim(len)) => {
                draft.height_binding = None;
                draft.layout.height = Some(len.validate_size("UI height")?);
            }
        }
        Ok(node)
    }

    #[hks(name = "fill", receiver, label = "Fill", preview = "localOnly", fluent(group = "Layout", order = 13))]
    fn ui_fill(context: &mut UiVmContext, node: UiNodeHandle) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        draft.width_binding = None;
        draft.height_binding = None;
        draft.layout.width = Some(Length::Fill);
        draft.layout.height = Some(Length::Fill);
        Ok(node)
    }

    #[hks(name = "fillWidth", receiver, label = "Fill Width", preview = "localOnly", fluent(group = "Layout", order = 14))]
    fn ui_fill_width(
        context: &mut UiVmContext,
        node: UiNodeHandle,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        draft.width_binding = None;
        draft.layout.width = Some(Length::Fill);
        Ok(node)
    }

    #[hks(name = "fillHeight", receiver, label = "Fill Height", preview = "localOnly", fluent(group = "Layout", order = 15))]
    fn ui_fill_height(
        context: &mut UiVmContext,
        node: UiNodeHandle,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        draft.height_binding = None;
        draft.layout.height = Some(Length::Fill);
        Ok(node)
    }

    #[hks(name = "fit", receiver, label = "Fit", preview = "localOnly", fluent(group = "Layout", order = 16))]
    fn ui_fit(context: &mut UiVmContext, node: UiNodeHandle) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        draft.width_binding = None;
        draft.height_binding = None;
        draft.layout.width = Some(Length::Fit);
        draft.layout.height = Some(Length::Fit);
        Ok(node)
    }

    #[hks(name = "minSize", receiver, label = "Min Size", preview = "localOnly", fluent(group = "Layout", order = 17))]
    fn ui_min_size(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Width")] width: Option<Dim>,
        #[hks(label = "Height")] height: Option<Dim>,
    ) -> Result<UiNodeHandle, NativeError> {
        if width.is_none() && height.is_none() {
            return Err(NativeError::message(
                "minSize() requires at least one of `width` or `height`",
            ));
        }
        let draft = context.node_mut(node)?;
        if let Some(Dim(w)) = width {
            draft.layout.min_width = Some(w.validate_bound("UI minSize width")?);
        }
        if let Some(Dim(h)) = height {
            draft.layout.min_height = Some(h.validate_bound("UI minSize height")?);
        }
        Ok(node)
    }

    #[hks(name = "maxSize", receiver, label = "Max Size", preview = "localOnly", fluent(group = "Layout", order = 18))]
    fn ui_max_size(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Width")] width: Option<Dim>,
        #[hks(label = "Height")] height: Option<Dim>,
    ) -> Result<UiNodeHandle, NativeError> {
        if width.is_none() && height.is_none() {
            return Err(NativeError::message(
                "maxSize() requires at least one of `width` or `height`",
            ));
        }
        let draft = context.node_mut(node)?;
        if let Some(Dim(w)) = width {
            draft.layout.max_width = Some(w.validate_bound("UI maxSize width")?);
        }
        if let Some(Dim(h)) = height {
            draft.layout.max_height = Some(h.validate_bound("UI maxSize height")?);
        }
        Ok(node)
    }

    #[hks(name = "aspectRatio", receiver, label = "Aspect Ratio", preview = "localOnly", fluent(group = "Layout", order = 19))]
    fn ui_aspect_ratio(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Ratio", range(0.01, 100.0, step = 0.05, soft_min = 0.25, soft_max = 4.0, decimals = 3), seed = 1.0)] ratio: f64,
    ) -> Result<UiNodeHandle, NativeError> {
        context.node_mut(node)?.layout.aspect_ratio =
            Some(positive(ratio, "UI aspectRatio")?);
        Ok(node)
    }

    #[hks(name = "weight", receiver, label = "Weight", preview = "localOnly", fluent(group = "Layout", order = 20))]
    fn ui_weight(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Weight", range(0.01, 1000.0, step = 0.1, soft_min = 0.5, soft_max = 10.0, decimals = 2), seed = 1.0)] value: f64,
    ) -> Result<UiNodeHandle, NativeError> {
        context.node_mut(node)?.layout.weight = Some(positive(value, "UI weight")?);
        Ok(node)
    }

    // --- Spacing Modifiers (pixel Float >= 0) ---

    #[hks(name = "gap", receiver, label = "Gap", preview = "localOnly", fluent(group = "Spacing", order = 21))]
    fn ui_gap(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Gap", subtype = "pixel", range(0.0, 10000.0, step = 1.0, soft_min = 0.0, soft_max = 128.0, decimals = 1), seed = 12.0)] value: f64,
    ) -> Result<UiNodeHandle, NativeError> {
        context.node_mut(node)?.layout.gap = non_negative(value, "UI gap")?;
        Ok(node)
    }

    #[hks(name = "padding", receiver, label = "Padding", preview = "localOnly", fluent(group = "Spacing", order = 22))]
    fn ui_padding(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "All", subtype = "pixel", range(0.0, 10000.0, step = 1.0, soft_min = 0.0, soft_max = 128.0, decimals = 1), seed = 16.0)] all: f64,
    ) -> Result<UiNodeHandle, NativeError> {
        let v = non_negative(all, "UI padding")?;
        context.node_mut(node)?.layout.padding = [v, v, v, v];
        Ok(node)
    }

    #[hks(name = "paddingXY", receiver, label = "Padding XY", preview = "localOnly", fluent(group = "Spacing", order = 23))]
    fn ui_padding_xy(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "X", subtype = "pixel", range(0.0, 10000.0, step = 1.0, soft_min = 0.0, soft_max = 128.0, decimals = 1), seed = 16.0)] x: f64,
        #[hks(label = "Y", subtype = "pixel", range(0.0, 10000.0, step = 1.0, soft_min = 0.0, soft_max = 128.0, decimals = 1), seed = 12.0)] y: f64,
    ) -> Result<UiNodeHandle, NativeError> {
        let x = non_negative(x, "UI paddingX")?;
        let y = non_negative(y, "UI paddingY")?;
        context.node_mut(node)?.layout.padding = [y, x, y, x];
        Ok(node)
    }

    #[hks(name = "paddingX", receiver, label = "Padding X", preview = "localOnly", fluent(group = "Spacing", order = 24))]
    fn ui_padding_x(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "X", subtype = "pixel", range(0.0, 10000.0, step = 1.0, soft_min = 0.0, soft_max = 128.0, decimals = 1), seed = 16.0)] value: f64,
    ) -> Result<UiNodeHandle, NativeError> {
        let v = non_negative(value, "UI paddingX")?;
        let p = &mut context.node_mut(node)?.layout.padding;
        p[1] = v;
        p[3] = v;
        Ok(node)
    }

    #[hks(name = "paddingY", receiver, label = "Padding Y", preview = "localOnly", fluent(group = "Spacing", order = 25))]
    fn ui_padding_y(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Y", subtype = "pixel", range(0.0, 10000.0, step = 1.0, soft_min = 0.0, soft_max = 128.0, decimals = 1), seed = 12.0)] value: f64,
    ) -> Result<UiNodeHandle, NativeError> {
        let v = non_negative(value, "UI paddingY")?;
        let p = &mut context.node_mut(node)?.layout.padding;
        p[0] = v;
        p[2] = v;
        Ok(node)
    }

    #[hks(name = "paddingTop", receiver, label = "Padding Top", preview = "localOnly", fluent(group = "Spacing", order = 26))]
    fn ui_padding_top(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Top", subtype = "pixel", range(0.0, 10000.0, step = 1.0, soft_min = 0.0, soft_max = 128.0, decimals = 1), seed = 16.0)] value: f64,
    ) -> Result<UiNodeHandle, NativeError> {
        context.node_mut(node)?.layout.padding[0] = non_negative(value, "UI paddingTop")?;
        Ok(node)
    }

    #[hks(name = "paddingRight", receiver, label = "Padding Right", preview = "localOnly", fluent(group = "Spacing", order = 27))]
    fn ui_padding_right(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Right", subtype = "pixel", range(0.0, 10000.0, step = 1.0, soft_min = 0.0, soft_max = 128.0, decimals = 1), seed = 16.0)] value: f64,
    ) -> Result<UiNodeHandle, NativeError> {
        context.node_mut(node)?.layout.padding[1] = non_negative(value, "UI paddingRight")?;
        Ok(node)
    }

    #[hks(name = "paddingBottom", receiver, label = "Padding Bottom", preview = "localOnly", fluent(group = "Spacing", order = 28))]
    fn ui_padding_bottom(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Bottom", subtype = "pixel", range(0.0, 10000.0, step = 1.0, soft_min = 0.0, soft_max = 128.0, decimals = 1), seed = 16.0)] value: f64,
    ) -> Result<UiNodeHandle, NativeError> {
        context.node_mut(node)?.layout.padding[2] = non_negative(value, "UI paddingBottom")?;
        Ok(node)
    }

    #[hks(name = "paddingLeft", receiver, label = "Padding Left", preview = "localOnly", fluent(group = "Spacing", order = 29))]
    fn ui_padding_left(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Left", subtype = "pixel", range(0.0, 10000.0, step = 1.0, soft_min = 0.0, soft_max = 128.0, decimals = 1), seed = 16.0)] value: f64,
    ) -> Result<UiNodeHandle, NativeError> {
        context.node_mut(node)?.layout.padding[3] = non_negative(value, "UI paddingLeft")?;
        Ok(node)
    }

    // --- Alignment, Placement, Position, Offset & Layering ---

    #[hks(name = "align", receiver, label = "Align", preview = "localOnly", fluent(group = "Alignment", order = 21))]
    fn ui_align(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Align")] value: Align,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        if !matches!(
            draft.kind,
            UiDraftKind::Row
                | UiDraftKind::Column
                | UiDraftKind::ChoiceOptions(_)
                | UiDraftKind::Scrollable(_)
        ) {
            return Err(NativeError::message(
                "align requires row, column, scroll, or choiceOptions",
            ));
        }
        draft.layout.align = Some(value);
        Ok(node)
    }

    #[hks(name = "justify", receiver, label = "Justify", preview = "localOnly", fluent(group = "Alignment", order = 22))]
    fn ui_justify(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Justify")] value: Justify,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        if !matches!(
            draft.kind,
            UiDraftKind::Row
                | UiDraftKind::Column
                | UiDraftKind::ChoiceOptions(_)
                | UiDraftKind::Scrollable(_)
        ) {
            return Err(NativeError::message(
                "justify requires row, column, scroll, or choiceOptions",
            ));
        }
        draft.layout.justify = Some(value);
        Ok(node)
    }

    #[hks(name = "alignSelf", receiver, label = "Align Self", preview = "localOnly", fluent(group = "Alignment", order = 23))]
    fn ui_align_self(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Align Self")] value: Align,
    ) -> Result<UiNodeHandle, NativeError> {
        context.node_mut(node)?.layout.align_self = Some(value);
        Ok(node)
    }

    #[hks(name = "contentAlign", receiver, label = "Content Align", preview = "localOnly", fluent(group = "Alignment", order = 24))]
    fn ui_content_align(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Content Align")] value: Anchor,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        if !matches!(draft.kind, UiDraftKind::Box | UiDraftKind::Grid(_)) {
            return Err(NativeError::message("contentAlign requires box or grid"));
        }
        draft.layout.content_align = Some(value);
        Ok(node)
    }

    #[hks(name = "place", receiver, label = "Place", preview = "localOnly", fluent(group = "Alignment", order = 25))]
    fn ui_place(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Place")] value: Anchor,
    ) -> Result<UiNodeHandle, NativeError> {
        context.node_mut(node)?.layout.place = Some(value);
        Ok(node)
    }

    #[hks(name = "position", receiver, label = "Position", preview = "localOnly", fluent(group = "Layout", order = 9))]
    fn ui_position(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "X")] x: Option<HksBindable<Dim>>,
        #[hks(label = "Y")] y: Option<HksBindable<Dim>>,
        #[hks(label = "Anchor")] anchor: Option<Anchor>,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        draft.layout.positioned = true;
        if let Some(x) = x {
            match x {
                HksBindable::Binding(binding) => draft.pos_x_binding = Some(binding),
                HksBindable::Value(Dim(len)) => {
                    draft.pos_x_binding = None;
                    draft.layout.position_x = Some(len.validate_position("UI position x")?);
                }
            }
        }
        if let Some(y) = y {
            match y {
                HksBindable::Binding(binding) => draft.pos_y_binding = Some(binding),
                HksBindable::Value(Dim(len)) => {
                    draft.pos_y_binding = None;
                    draft.layout.position_y = Some(len.validate_position("UI position y")?);
                }
            }
        }
        if let Some(anchor) = anchor {
            draft.layout.position_anchor = anchor;
        }
        Ok(node)
    }

    #[hks(name = "offset", receiver, label = "Offset", preview = "localOnly", fluent(group = "Transform", order = 26))]
    fn ui_offset(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "X", subtype = "pixel", range(-10000.0, 10000.0, step = 1.0, soft_min = -400.0, soft_max = 400.0, decimals = 1), seed = 0.0)] x: Option<f64>,
        #[hks(label = "Y", subtype = "pixel", range(-10000.0, 10000.0, step = 1.0, soft_min = -400.0, soft_max = 400.0, decimals = 1), seed = 0.0)] y: Option<f64>,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        if let Some(x) = x {
            draft.layout.offset[0] = finite_f32(x, "UI offset x")?;
        }
        if let Some(y) = y {
            draft.layout.offset[1] = finite_f32(y, "UI offset y")?;
        }
        Ok(node)
    }

    #[hks(name = "zIndex", receiver, label = "Z-Index", preview = "localOnly", fluent(group = "Layout", order = 27))]
    fn ui_z_index(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Z-Index", range(-10000.0, 10000.0, step = 1.0, soft_min = -10.0, soft_max = 100.0), seed = 0)] value: i32,
    ) -> Result<UiNodeHandle, NativeError> {
        context.node_mut(node)?.layout.z_index = Some(value);
        Ok(node)
    }

    #[hks(name = "surface", receiver, label = "Surface", preview = "localOnly", fluent(group = "Appearance", order = 30))]
    fn ui_surface(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Red", range(0.0, 1.0, step = 0.01, decimals = 2), seed = 0.1)] red: f64,
        #[hks(label = "Green", range(0.0, 1.0, step = 0.01, decimals = 2), seed = 0.1)] green: f64,
        #[hks(label = "Blue", range(0.0, 1.0, step = 0.01, decimals = 2), seed = 0.12)] blue: f64,
        #[hks(label = "Alpha", range(0.0, 1.0, step = 0.01, decimals = 2), seed = 0.9)] alpha: f64,
    ) -> Result<UiNodeHandle, NativeError> {
        context.node_mut(node)?.layout.surface = Some([
            color_component(red)?,
            color_component(green)?,
            color_component(blue)?,
            color_component(alpha)?,
        ]);
        Ok(node)
    }

    #[hks(name = "border", receiver, label = "Border", preview = "localOnly", fluent(group = "Appearance", order = 31))]
    fn ui_border(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Width", subtype = "pixel", range(0.0, 128.0, step = 1.0, soft_min = 0.0, soft_max = 16.0, decimals = 1), seed = 1.0)] width: f64,
        #[hks(label = "Red", range(0.0, 1.0, step = 0.01, decimals = 2), seed = 1.0)] red: f64,
        #[hks(label = "Green", range(0.0, 1.0, step = 0.01, decimals = 2), seed = 1.0)] green: f64,
        #[hks(label = "Blue", range(0.0, 1.0, step = 0.01, decimals = 2), seed = 1.0)] blue: f64,
        #[hks(label = "Alpha", range(0.0, 1.0, step = 0.01, decimals = 2), seed = 1.0)] alpha: f64,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        draft.layout.border_width = Some(non_negative(width, "UI border width")?);
        draft.layout.border_color = Some([
            color_component(red)?,
            color_component(green)?,
            color_component(blue)?,
            color_component(alpha)?,
        ]);
        Ok(node)
    }

    #[hks(name = "radius", receiver, label = "Corner Radius", preview = "localOnly", fluent(group = "Appearance", order = 31))]
    fn ui_radius(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Radius", subtype = "pixel", range(0.0, 1000.0, step = 1.0, soft_min = 0.0, soft_max = 64.0, decimals = 1), seed = 8.0)] value: f64,
    ) -> Result<UiNodeHandle, NativeError> {
        context.node_mut(node)?.layout.radius = Some(non_negative(value, "UI radius")?);
        Ok(node)
    }

    /// Set a custom-content button's hover surface without replacing its children.
    #[hks(name = "hoveredSurface", receiver, label = "Hovered Surface", fluent(group = "Appearance", order = 32))]
    fn ui_hovered_surface(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Red", range(0.0, 1.0, step = 0.01, decimals = 2), seed = 0.2)] red: f64,
        #[hks(label = "Green", range(0.0, 1.0, step = 0.01, decimals = 2), seed = 0.2)] green: f64,
        #[hks(label = "Blue", range(0.0, 1.0, step = 0.01, decimals = 2), seed = 0.25)] blue: f64,
        #[hks(label = "Alpha", range(0.0, 1.0, step = 0.01, decimals = 2), seed = 0.95)] alpha: f64,
    ) -> Result<UiNodeHandle, NativeError> {
        context.node_mut(node)?.hovered_surface = Some([
            color_component(red)?,
            color_component(green)?,
            color_component(blue)?,
            color_component(alpha)?,
        ]);
        Ok(node)
    }

    #[hks(name = "fontSize", receiver, label = "Font Size", preview = "localOnly", fluent(group = "Typography", order = 50))]
    fn ui_font_size(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Size", subtype = "pixel", range(0.0, 1024.0, step = 1.0, soft_min = 8.0, soft_max = 128.0, decimals = 1), seed = 28.0)] size: f64,
    ) -> Result<UiNodeHandle, NativeError> {
        context.node_mut(node)?.text_size = Some(non_negative(size, "UI font size")?);
        Ok(node)
    }

    /// Absolute baseline spacing in logical layout pixels, independent of font size.
    #[hks(name = "lineHeight", receiver, label = "Line Height", fluent(group = "Typography", order = 52))]
    fn ui_line_height(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Height", subtype = "pixel", range(1.0, 2048.0, step = 1.0, soft_min = 10.0, soft_max = 160.0, decimals = 1), seed = 36.0)] height: f64,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        if !matches!(draft.kind, UiDraftKind::Text(_)) {
            return Err(NativeError::message("lineHeight requires text"));
        }
        draft.layout.line_height = Some(positive(height, "UI line height")?);
        Ok(node)
    }

    #[hks(name = "fontFamily", receiver, label = "Font Family", fluent(group = "Typography", order = 54))]
    fn ui_font_family(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Family", asset = "font")] family: String,
    ) -> Result<UiNodeHandle, NativeError> {
        if family.trim().is_empty() {
            return Err(NativeError::message("font family must not be empty"));
        }
        context.node_mut(node)?.layout.font_family = Some(family);
        Ok(node)
    }

    /// Horizontal text alignment: 0 = left, 0.5 = center, 1 = right.
    #[hks(name = "textAlign", receiver, label = "Text Align", fluent(group = "Typography", order = 56))]
    fn ui_text_align(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Align", subtype = "factor", range(0.0, 1.0, step = 0.05, decimals = 2), seed = 0.5)] align: f64,
    ) -> Result<UiNodeHandle, NativeError> {
        if !align.is_finite() || !(0.0..=1.0).contains(&align) {
            return Err(NativeError::message(
                "text alignment must be between 0 and 1",
            ));
        }
        context.node_mut(node)?.text_align = Some(align as f32);
        Ok(node)
    }

    #[hks(name = "color", receiver, label = "Text Color", preview = "localOnly", fluent(group = "Typography", order = 58))]
    fn ui_color(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Red", range(0.0, 1.0, step = 0.01, decimals = 2), seed = 1.0)] red: f64,
        #[hks(label = "Green", range(0.0, 1.0, step = 0.01, decimals = 2), seed = 1.0)] green: f64,
        #[hks(label = "Blue", range(0.0, 1.0, step = 0.01, decimals = 2), seed = 1.0)] blue: f64,
        #[hks(label = "Alpha", range(0.0, 1.0, step = 0.01, decimals = 2), seed = 1.0)] alpha: f64,
    ) -> Result<UiNodeHandle, NativeError> {
        context.node_mut(node)?.text_color = Some([
            color_component(red)?,
            color_component(green)?,
            color_component(blue)?,
            color_component(alpha)?,
        ]);
        Ok(node)
    }

    #[hks(name = "rotation", receiver)]
    fn rotation(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        degrees: f64,
    ) -> Result<UiNodeHandle, NativeError> {
        if !degrees.is_finite() {
            return Err(NativeError::message("rotation requires a finite angle"));
        }
        context.node_mut(node)?.layout.rotation = (degrees % 360.0) as f32;
        Ok(node)
    }

    #[hks(name = "backgroundImage", receiver, label = "Background Image", fluent(group = "Appearance", order = 34))]
    fn ui_background_image(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Texture", asset = "texture")] path: String,
    ) -> Result<UiNodeHandle, NativeError> {
        context.node_mut(node)?.background_texture = Some(path);
        Ok(node)
    }

    #[hks(name = "buttonImage", receiver, label = "Button Image", fluent(group = "Appearance", order = 36))]
    fn ui_button_image(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Texture", asset = "texture")] texture: String,
    ) -> Result<UiNodeHandle, NativeError> {
        context.node_mut(node)?.button_background_texture = Some(texture);
        Ok(node)
    }

    #[hks(name = "hoveredButtonImage", receiver, label = "Hovered Button Image", fluent(group = "Appearance", order = 38))]
    fn ui_hovered_button_image(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Texture", asset = "texture")] texture: String,
    ) -> Result<UiNodeHandle, NativeError> {
        context.node_mut(node)?.button_hovered_background_texture = Some(texture);
        Ok(node)
    }

    #[hks(name = "overlay", receiver, label = "Overlay Color", fluent(group = "Mount", order = 40))]
    fn ui_overlay(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Red", range(0.0, 1.0, step = 0.01, decimals = 2), seed = 0.0)] red: f64,
        #[hks(label = "Green", range(0.0, 1.0, step = 0.01, decimals = 2), seed = 0.0)] green: f64,
        #[hks(label = "Blue", range(0.0, 1.0, step = 0.01, decimals = 2), seed = 0.0)] blue: f64,
        #[hks(label = "Alpha", range(0.0, 1.0, step = 0.01, decimals = 2), seed = 0.5)] alpha: f64,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        draft.mark_root_metadata("overlay");
        draft.overlay = Some([
            color_component(red)?,
            color_component(green)?,
            color_component(blue)?,
            color_component(alpha)?,
        ]);
        Ok(node)
    }

    #[hks(name = "overlayOrder", receiver)]
    fn overlay_order(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        order: i32,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        draft.mark_root_metadata("overlayOrder");
        draft.overlay_order = Some(order);
        Ok(node)
    }

    #[hks(name = "enabled", receiver)]
    fn ui_enabled(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        enabled: HksBindable<bool>,
    ) -> Result<UiNodeHandle, NativeError> {
        match enabled {
            HksBindable::Value(enabled) => {
                let draft = context.node_mut(node)?;
                draft.enabled = enabled;
                draft.enabled_binding = None;
            }
            HksBindable::Binding(enabled) => {
                context.node_mut(node)?.enabled_binding = Some(enabled)
            }
        }
        Ok(node)
    }

    #[hks(name = "visible", receiver)]
    fn ui_visible(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        visible: HksBindable<bool>,
    ) -> Result<UiNodeHandle, NativeError> {
        match visible {
            HksBindable::Value(visible) => {
                let draft = context.node_mut(node)?;
                draft.visible = visible;
                draft.visible_binding = None;
            }
            HksBindable::Binding(visible) => {
                context.node_mut(node)?.visible_binding = Some(visible)
            }
        }
        Ok(node)
    }

    #[hks(name = "opacity", receiver, label = "Opacity", preview = "localOnly", fluent(group = "Appearance", order = 42))]
    fn ui_opacity(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Opacity", subtype = "factor", range(0.0, 1.0, step = 0.01, decimals = 2), seed = 1.0)] alpha: HksBindable<f64>,
    ) -> Result<UiNodeHandle, NativeError> {
        match alpha {
            HksBindable::Value(alpha) => {
                let alpha = color_component(alpha)?;
                let draft = context.node_mut(node)?;
                draft.opacity = Some(alpha);
                draft.opacity_binding = None;
            }
            HksBindable::Binding(alpha) => {
                context.node_mut(node)?.opacity_binding = Some(alpha);
            }
        }
        Ok(node)
    }

    #[hks(name = "clip", receiver)]
    fn ui_clip(context: &mut UiVmContext, node: UiNodeHandle) -> Result<UiNodeHandle, NativeError> {
        context.node_mut(node)?.layout.clip = true;
        Ok(node)
    }

    #[hks(name = "contentFit", receiver, label = "Content Fit", preview = "localOnly", fluent(group = "Appearance", order = 43))]
    fn ui_content_fit(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Fit")] value: ContentFit,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        if !matches!(draft.kind, UiDraftKind::Image(_)) {
            return Err(NativeError::message("contentFit requires an image node"));
        }
        draft.layout.content_fit = value;
        Ok(node)
    }

    #[hks(name = "tint", receiver, label = "Image Tint", preview = "localOnly", fluent(group = "Appearance", order = 44))]
    fn ui_tint(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Red", range(0.0, 1.0, step = 0.01, decimals = 2), seed = 1.0)] red: f64,
        #[hks(label = "Green", range(0.0, 1.0, step = 0.01, decimals = 2), seed = 1.0)] green: f64,
        #[hks(label = "Blue", range(0.0, 1.0, step = 0.01, decimals = 2), seed = 1.0)] blue: f64,
        #[hks(label = "Alpha", range(0.0, 1.0, step = 0.01, decimals = 2), seed = 1.0)] alpha: f64,
    ) -> Result<UiNodeHandle, NativeError> {
        let tint = [
            color_component(red)?,
            color_component(green)?,
            color_component(blue)?,
            color_component(alpha)?,
        ];
        let draft = context.node_mut(node)?;
        if !matches!(draft.kind, UiDraftKind::Image(_)) {
            return Err(NativeError::message("tint requires an image node"));
        }
        draft.layout.image_tint = Some(tint);
        Ok(node)
    }

    #[hks(name = "textShadow", receiver)]
    fn ui_text_shadow(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        enabled: bool,
    ) -> Result<UiNodeHandle, NativeError> {
        context.node_mut(node)?.layout.text_shadow = Some(enabled);
        Ok(node)
    }

    #[hks(name = "fitText", receiver)]
    fn ui_fit_text(
        context: &mut UiVmContext,
        node: UiNodeHandle,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        if !matches!(draft.kind, UiDraftKind::Text(_)) {
            return Err(NativeError::message("fitText requires text"));
        }
        draft.layout.text_fit = true;
        Ok(node)
    }

    #[hks(name = "underlineImage", receiver)]
    fn ui_underline_image(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        image: String,
        height: f64,
        offset: f64,
    ) -> Result<UiNodeHandle, NativeError> {
        if !height.is_finite() || height <= 0.0 || !offset.is_finite() {
            return Err(NativeError::message(
                "underlineImage requires a positive height and finite offset",
            ));
        }
        let draft = context.node_mut(node)?;
        if !matches!(draft.kind, UiDraftKind::Text(_)) {
            return Err(NativeError::message("underlineImage requires text"));
        }
        draft.layout.text_underline = Some(crate::ui::TextUnderline {
            texture: ScreenTexture {
                path: image,
                rect: None,
            },
            height: height as f32,
            offset: offset as f32,
        });
        Ok(node)
    }

    #[hks(name = "flipX", receiver)]
    fn ui_flip_x(
        context: &mut UiVmContext,
        node: UiNodeHandle,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        if !matches!(draft.kind, UiDraftKind::Image(_)) {
            return Err(NativeError::message("flipX requires an image node"));
        }
        draft.layout.flip_x = true;
        Ok(node)
    }

    #[hks(name = "range", receiver)]
    fn ui_range(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        min: f64,
        max: f64,
    ) -> Result<UiNodeHandle, NativeError> {
        let min = finite_f32(min, "progress minimum")?;
        let max = finite_f32(max, "progress maximum")?;
        if max <= min {
            return Err(NativeError::message(
                "progress maximum must be greater than its minimum",
            ));
        }
        let UiDraftKind::Progress {
            min: draft_min,
            max: draft_max,
            ..
        } = &mut context.node_mut(node)?.kind
        else {
            return Err(NativeError::message(
                "range is only valid on progress nodes",
            ));
        };
        *draft_min = min;
        *draft_max = max;
        Ok(node)
    }

    #[hks(name = "hoveredWhenDisabled", receiver)]
    fn ui_hovered_when_disabled(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        enabled: bool,
    ) -> Result<UiNodeHandle, NativeError> {
        context.node_mut(node)?.hovered_when_disabled = enabled;
        Ok(node)
    }

    #[hks(name = "hoverScale", receiver)]
    fn ui_hover_scale(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        scale: f64,
    ) -> Result<UiNodeHandle, NativeError> {
        context.node_mut(node)?.hover_scale = positive(scale, "UI hover scale")?;
        Ok(node)
    }

    /// Moves a node and its descendants on hover; active optionally holds that pose.
    #[hks(name = "hoverOffset", receiver)]
    fn ui_hover_offset(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        x: f64,
        y: f64,
        active: Option<HksBindable<bool>>,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        draft.layout.hover_offset = Some([finite_f32(x, "hover x")?, finite_f32(y, "hover y")?]);
        match active.unwrap_or(HksBindable::Value(false)) {
            HksBindable::Value(active) => {
                draft.layout.hover_active = active;
                draft.hover_active = None;
            }
            HksBindable::Binding(binding) => draft.hover_active = Some(binding),
        }
        Ok(node)
    }

    #[hks(name = "pressScale", receiver)]
    fn ui_press_scale(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        scale: f64,
    ) -> Result<UiNodeHandle, NativeError> {
        context.node_mut(node)?.press_scale = positive(scale, "UI press scale")?;
        Ok(node)
    }

    #[hks(name = "scrollSpeed", receiver)]
    fn ui_scroll_speed(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        speed: f64,
    ) -> Result<UiNodeHandle, NativeError> {
        context.node_mut(node)?.scroll_speed = positive(speed, "UI scroll speed")?;
        Ok(node)
    }

    #[hks(name = "initialScroll", receiver, label = "Initial Scroll", fluent(group = "Scroll", order = 60))]
    fn initial_scroll(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Anchor")] value: crate::ui::ScrollAnchor,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        if !matches!(draft.kind, UiDraftKind::Scrollable(_)) {
            return Err(NativeError::message(
                "initialScroll requires scroll",
            ));
        }
        draft.default_scroll_anchor = value;
        Ok(node)
    }

    #[hks(name = "dragScroll", receiver, label = "Drag Scroll", fluent(group = "Scroll", order = 62))]
    fn ui_drag_scroll(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Enabled")] enabled: Option<bool>,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        if !matches!(draft.kind, UiDraftKind::Scrollable(_)) {
            return Err(NativeError::message(
                "dragScroll requires scroll",
            ));
        }
        draft.drag_scroll = enabled.unwrap_or(true);
        Ok(node)
    }

    #[hks(name = "checked", receiver, label = "Checked Content", role = "contentBuilder", fluent(group = "Content", order = 80))]
    fn ui_checked(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Content", role = "contentBuilder")] content: UiVoidCallable,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        if !matches!(draft.kind, UiDraftKind::Toggle(_)) {
            return Err(NativeError::message(
                "checked content is only valid on toggle nodes",
            ));
        }
        draft.checked = Some(content);
        Ok(node)
    }

    #[hks(name = "hovered", receiver, label = "Hovered Content", role = "contentBuilder", fluent(group = "Content", order = 82))]
    fn ui_hovered(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Content", role = "contentBuilder")] content: UiVoidCallable,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        if !matches!(draft.kind, UiDraftKind::Button(_)) {
            return Err(NativeError::message(
                "hovered content is only valid on buttons",
            ));
        }
        draft.hovered = Some(content);
        Ok(node)
    }

    #[hks(name = "pressed", receiver, label = "Pressed Content", role = "contentBuilder", fluent(group = "Content", order = 84))]
    fn ui_pressed(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        #[hks(label = "Content", role = "contentBuilder")] content: UiVoidCallable,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        if !matches!(draft.kind, UiDraftKind::Button(_)) {
            return Err(NativeError::message(
                "pressed content is only valid on buttons",
            ));
        }
        draft.pressed = Some(content);
        Ok(node)
    }

    #[hks(name = "onClick", receiver, effect = event_handler)]
    fn ui_on_click(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        handler: UiVoidCallable,
    ) -> Result<UiNodeHandle, NativeError> {
        let draft = context.node_mut(node)?;
        if !matches!(draft.kind, UiDraftKind::Button(_)) {
            return Err(NativeError::message(
                "onClick can only be applied to button nodes",
            ));
        }
        draft.on_click = Some(handler);
        Ok(node)
    }

    #[hks(name = "time", receiver)]
    fn ui_time(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        duration: ScriptDuration,
    ) -> Result<UiNodeHandle, NativeError> {
        let target = context.node_mut(node)?.timing_target;
        match target {
            UiTimingTarget::Animation => {
                let spec = ui_animation_spec(context, node)?.with_time(duration.as_seconds())?;
                ui_animation(context, node, spec)
            }
            UiTimingTarget::ScreenTransition | UiTimingTarget::ContentTransition => {
                if !(0..=60_000_000_000).contains(&duration.as_nanos()) {
                    return Err(NativeError::message(
                        "UI transition time must be within 0s..60s",
                    ));
                }
                let draft = context.node_mut(node)?;
                let duration = std::time::Duration::from_nanos(duration.as_nanos() as u64);
                match target {
                    UiTimingTarget::ScreenTransition => draft.fade_duration = duration,
                    UiTimingTarget::ContentTransition => draft.content_fade_duration = duration,
                    _ => unreachable!(),
                }
                Ok(node)
            }
            UiTimingTarget::Timer(index) => {
                if !(0..=86_400_000_000_000).contains(&duration.as_nanos()) {
                    return Err(NativeError::message(
                        "UI timer time must be within 0s..86400s",
                    ));
                }
                context.node_mut(node)?.timers[index].0 = duration;
                Ok(node)
            }
        }
    }
    #[hks(name = "easing", receiver)]
    fn ui_easing(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        easing: crate::script::animation::Easing,
    ) -> Result<UiNodeHandle, NativeError> {
        let spec = ui_animation_spec(context, node)?.with_easing(easing)?;
        ui_animation(context, node, spec)
    }
    #[hks(name = "repeatForever", receiver)]
    fn ui_repeat_forever(
        context: &mut UiVmContext,
        node: UiNodeHandle,
    ) -> Result<UiNodeHandle, NativeError> {
        let spec = ui_animation_spec(context, node)?.repeat_forever();
        ui_animation(context, node, spec)
    }

    fn ui_animation_spec(
        context: &mut UiVmContext,
        node: UiNodeHandle,
    ) -> Result<AnimationSpec, NativeError> {
        let draft = context.node_mut(node)?;
        Ok(draft
            .phase_animation
            .as_ref()
            .map(|p| p.spec)
            .or(draft.animation)
            .unwrap_or(AnimationSpec::Linear(0.3, false)))
    }
    fn ui_animation(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        animation: AnimationSpec,
    ) -> Result<UiNodeHandle, NativeError> {
        if !animation.duration().is_finite() || animation.duration() <= 0.0 {
            return Err(NativeError::message(
                "UI animation duration must be greater than zero",
            ));
        }
        let draft = context.node_mut(node)?;
        if let Some(phase) = draft.phase_animation.as_mut() {
            phase.spec = animation;
        } else {
            draft.animation = Some(animation);
        }
        Ok(node)
    }

    #[allow(non_snake_case)]
    #[hks(name = "phaseAnimator", receiver)]
    fn ui_phase_animator(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        phases: Vec<AnimationPhase>,
    ) -> Result<UiNodeHandle, NativeError> {
        let animation = ui_animation_spec(context, node)?;
        validate_phase_animation(&phases, animation)?;
        context.node_mut(node)?.phase_animation = Some(UiPhaseAnimation {
            phases,
            spec: animation,
            continuous_rotation: false,
        });
        context.node_mut(node)?.timing_target = UiTimingTarget::Animation;
        Ok(node)
    }

    #[hks(name = "spin", receiver)]
    fn ui_spin(context: &mut UiVmContext, node: UiNodeHandle) -> Result<UiNodeHandle, NativeError> {
        context.node_mut(node)?.phase_animation = Some(UiPhaseAnimation {
            phases: vec![
                AnimationPhase::Transform(0.0, 1.0, 0.0, 0.0),
                AnimationPhase::Transform(360.0, 1.0, 0.0, 0.0),
            ],
            spec: AnimationSpec::Linear(1.0, true),
            continuous_rotation: true,
        });
        context.node_mut(node)?.timing_target = UiTimingTarget::Animation;
        Ok(node)
    }

    #[hks(name = "pulse", receiver)]
    fn ui_pulse(
        context: &mut UiVmContext,
        node: UiNodeHandle,
    ) -> Result<UiNodeHandle, NativeError> {
        context.node_mut(node)?.phase_animation = Some(UiPhaseAnimation {
            phases: vec![
                AnimationPhase::Transform(0.0, 1.0, 0.0, 0.0),
                AnimationPhase::Transform(0.0, 1.06, 0.0, 0.0),
            ],
            spec: AnimationSpec::EaseInOut(1.0, true),
            continuous_rotation: false,
        });
        context.node_mut(node)?.timing_target = UiTimingTarget::Animation;
        Ok(node)
    }

    #[hks(name = "bob", receiver)]
    fn ui_bob(
        context: &mut UiVmContext,
        node: UiNodeHandle,
        distance: Option<f64>,
    ) -> Result<UiNodeHandle, NativeError> {
        let distance = distance.unwrap_or(8.0);
        if !distance.is_finite() {
            return Err(NativeError::message("bob distance must be finite"));
        }
        context.node_mut(node)?.phase_animation = Some(UiPhaseAnimation {
            phases: vec![
                AnimationPhase::Transform(0.0, 1.0, 0.0, 0.0),
                AnimationPhase::Transform(0.0, 1.0, 0.0, distance),
            ],
            spec: AnimationSpec::EaseInOut(1.0, true),
            continuous_rotation: false,
        });
        context.node_mut(node)?.timing_target = UiTimingTarget::Animation;
        Ok(node)
    }
}

#[hiraku_script::hks_module(effect = effect)]
mod application_actions {
    use crate::{
        script::ui_vm::{UiEffectHandle, UiVmContext},
        ui::UiEffect,
    };
    use hiraku_script::native::NativeError;

    #[hks(name = "exit")]
    fn exit_application(context: &mut UiVmContext) -> Result<UiEffectHandle, NativeError> {
        Ok(context.insert_effect(UiEffect::Exit))
    }
}

#[hiraku_script::hks_module("ui", effect = effect)]
mod ui_actions {
    use crate::{
        script::ui_vm::UiVmContext,
        ui::{UiEffect, UiTarget},
    };
    use hiraku_script::{
        Value,
        native::{IntoHksValue, NativeError},
    };

    #[hks(raw)]
    fn native_open(
        context: &mut UiVmContext,
        call: &hiraku_script::BuiltinCall,
    ) -> Result<Value, NativeError> {
        if !context.in_callback {
            return Err(NativeError::message(
                "ui.open can only be called inside an event callback (such as .onClick), not during UI render",
            ));
        }
        let [component_arg, props_arg] = call.arguments.as_slice() else {
            return Err(NativeError::message(
                "ui.open requires a component function and props argument",
            ));
        };
        if !matches!(component_arg.value, Value::Function { .. }) {
            return Err(NativeError::TypeMismatch("UI component function reference"));
        }
        let target = UiTarget::decode_with_program(
            &component_arg.value,
            context.role_codec,
            context.program.as_ref(),
        )?;
        if matches!(&target, UiTarget::Component(path) if path.trim().is_empty()) {
            return Err(NativeError::message("UI component must not be empty"));
        }
        let origin = context
            .ui_call_origin
            .take()
            .or_else(|| context.navigation_origin.clone());
        let payload = crate::script::ui::UiPayload::encode(&props_arg.value, &context.symbols)
            .map_err(NativeError::message)?;
        Ok(context
            .insert_effect(UiEffect::OpenUi {
                target,
                origin,
                arguments: vec![payload],
            })
            .into_hks_value())
    }

    #[hks(name = "openRole", raw)]
    fn native_open_role(
        context: &mut UiVmContext,
        call: &hiraku_script::BuiltinCall,
    ) -> Result<Value, NativeError> {
        if !context.in_callback {
            return Err(NativeError::message(
                "ui.openRole can only be called inside an event callback (such as .onClick), not during UI render",
            ));
        }
        let [role_arg, props_arg] = call.arguments.as_slice() else {
            return Err(NativeError::message(
                "ui.openRole requires a Role and props argument",
            ));
        };
        let role = context
            .role_codec
            .ok_or(NativeError::TypeMismatch("Role"))?
            .decode(&role_arg.value)?;
        let payload = crate::script::ui::UiPayload::encode(&props_arg.value, &context.symbols)
            .map_err(NativeError::message)?;
        Ok(context
            .insert_effect(UiEffect::OpenUi {
                target: UiTarget::Role(role),
                origin: None,
                arguments: vec![payload],
            })
            .into_hks_value())
    }

    #[hks(name = "state", raw, effect = query)]
    fn local_state(
        context: &mut UiVmContext,
        call: &hiraku_script::BuiltinCall,
    ) -> Result<Value, NativeError> {
        let [key_arg, init_arg] = call.arguments.as_slice() else {
            return Err(NativeError::message(
                "ui.state requires a key string and an initial value",
            ));
        };
        let Value::String(key) = &key_arg.value else {
            return Err(NativeError::TypeMismatch("String"));
        };
        let storage_key = format!("__ui_state.{key}");
        if let Some(existing) = context.local_globals.get(&storage_key) {
            Ok(existing.clone())
        } else {
            context
                .local_globals
                .insert(storage_key, init_arg.value.clone());
            Ok(init_arg.value.clone())
        }
    }

    #[hks(name = "setState", raw)]
    fn set_local_state(
        context: &mut UiVmContext,
        call: &hiraku_script::BuiltinCall,
    ) -> Result<Value, NativeError> {
        if !context.in_callback {
            return Err(NativeError::message(
                "ui.setState can only be called inside an event callback (such as .onClick), not during UI render",
            ));
        }
        let [key_arg, value_arg] = call.arguments.as_slice() else {
            return Err(NativeError::message(
                "ui.setState requires a key string and a value",
            ));
        };
        let Value::String(key) = &key_arg.value else {
            return Err(NativeError::TypeMismatch("String"));
        };
        let storage_key = format!("__ui_state.{key}");
        context
            .local_globals
            .insert(storage_key, value_arg.value.clone());
        Ok(Value::Unit)
    }
}

fn close_ui(
    context: &mut UiVmContext,
    call: &hiraku_script::BuiltinCall,
) -> Result<Value, NativeError> {
    ui_result(context, call, false)
}
fn complete_ui(
    context: &mut UiVmContext,
    call: &hiraku_script::BuiltinCall,
) -> Result<Value, NativeError> {
    ui_result(context, call, true)
}
fn ui_result(
    context: &mut UiVmContext,
    call: &hiraku_script::BuiltinCall,
    complete: bool,
) -> Result<Value, NativeError> {
    if !context.in_callback {
        return Err(NativeError::message(
            "ui.close can only be called inside an event callback (such as .onClick), not during UI render",
        ));
    }
    let argument = call
        .arguments
        .first()
        .map(|arg| &arg.value)
        .unwrap_or(&Value::Unit);
    let value = crate::script::ui::UiPayload::encode(argument, &context.symbols)
        .map_err(NativeError::message)?;
    if !complete {
        if context.modal_close_consumed {
            return Ok(Value::Unit);
        }
        context.modal_close_consumed = true;
    }
    Ok(context
        .insert_effect(if complete {
            UiEffect::CompleteUi { value }
        } else {
            UiEffect::CloseUi {
                value,
                instance: context.modal_instance_id,
            }
        })
        .into_hks_value())
}

#[hiraku_script::hks_module("clock", effect = query)]
mod clock_queries {
    use crate::script::ui_vm::UiVmContext;
    use hiraku_script::{ScriptDuration, native::NativeError};

    #[hks]
    fn remaining(
        context: &mut UiVmContext,
        name: String,
    ) -> Result<Option<ScriptDuration>, NativeError> {
        context.values.countdown_remaining(&name)
    }
}

impl crate::script::storage_api::StorageHost for UiVmContext {
    type Receipt = UiEffectHandle;
    const MODE: crate::script::storage_api::StorageMode =
        crate::script::storage_api::StorageMode::UiQueued;
    fn query_mode(&self) -> crate::storage::ui_queries::ReadMode {
        self.read_mode
    }

    fn storage_mutation(
        &mut self,
        mutation: crate::script::storage_api::StorageMutation,
        slot: String,
    ) -> Result<UiEffectHandle, NativeError> {
        use crate::script::storage_api::StorageMutation;
        Ok(self.insert_effect(match mutation {
            StorageMutation::Save => UiEffect::Save { slot },
            StorageMutation::Load => UiEffect::Load { slot },
            StorageMutation::Delete => UiEffect::DeleteSave { slot },
        }))
    }
}

#[hiraku_script::hks_module("history", effect = effect)]
mod history_actions {
    use crate::{
        script::ui_vm::{UiEffectHandle, UiVmContext},
        ui::UiEffect,
    };
    use hiraku_script::native::NativeError;

    #[hks]
    fn rollback(context: &mut UiVmContext, id: i64) -> Result<UiEffectHandle, NativeError> {
        let id = u64::try_from(id).ok().filter(|id| *id > 0).ok_or_else(|| {
            NativeError::message("history.rollback expects a positive history entry ID")
        })?;
        Ok(context.insert_effect(UiEffect::HistoryRollback { id }))
    }

    #[hks(name = "rollbackScene")]
    fn rollback_scene(context: &mut UiVmContext, id: i64) -> Result<UiEffectHandle, NativeError> {
        let id = usize::try_from(id).ok().filter(|id| *id != 0)
            .ok_or_else(|| NativeError::message("history.rollbackScene expects a positive scene ID"))?;
        Ok(context.insert_effect(UiEffect::RollbackScene { id }))
    }

    #[hks(name = "previousScene")]
    fn previous_scene(context: &mut UiVmContext) -> Result<UiEffectHandle, NativeError> {
        Ok(context.insert_effect(UiEffect::PreviousCheckpoint(crate::state::SeekKind::Scene)))
    }
    #[hks(name = "previousChoice")]
    fn previous_choice(context: &mut UiVmContext) -> Result<UiEffectHandle, NativeError> {
        Ok(context.insert_effect(UiEffect::PreviousCheckpoint(crate::state::SeekKind::Choice)))
    }
    #[hks(name = "nextScene")]
    fn next_scene(context: &mut UiVmContext) -> Result<UiEffectHandle, NativeError> {
        Ok(context.insert_effect(UiEffect::NextCheckpoint(crate::state::SeekKind::Scene)))
    }
    #[hks(name = "nextChoice")]
    fn next_choice(context: &mut UiVmContext) -> Result<UiEffectHandle, NativeError> {
        Ok(context.insert_effect(UiEffect::NextCheckpoint(crate::state::SeekKind::Choice)))
    }
}

#[hiraku_script::hks_module("preferences", effect = effect)]
mod preference_actions {
    use crate::storage::{PreferenceChange, UserSettings};
    use crate::{
        script::ui_vm::{UiEffectHandle, UiVmContext},
        ui::UiEffect,
    };
    use hiraku_script::native::NativeError;
    use hiraku_script::ScriptDuration;

    fn change(
        context: &mut UiVmContext,
        value: PreferenceChange,
    ) -> Result<UiEffectHandle, NativeError> {
        UserSettings::default()
            .apply(&value)
            .map_err(NativeError::message)?;
        Ok(context.insert_effect(UiEffect::SetPreference(value)))
    }

    #[hks(name = "highlightRead", effect = query)]
    fn highlight_read(context: &mut UiVmContext) -> Result<bool, NativeError> {
        Ok(context.values.preferences().reading.highlight_read)
    }
    #[hks(name = "setHighlightRead")]
    fn set_highlight_read(context: &mut UiVmContext, value: bool) -> Result<UiEffectHandle, NativeError> {
        change(context, PreferenceChange::HighlightRead(value))
    }

    #[hks(name = "skipUnread", effect = query)]
    fn skip_unread(context: &mut UiVmContext) -> Result<bool, NativeError> {
        Ok(context.values.preferences().reading.skip_unread)
    }
    #[hks(name = "setSkipUnread")]
    fn set_skip_unread(context: &mut UiVmContext, value: bool) -> Result<UiEffectHandle, NativeError> {
        change(context, PreferenceChange::SkipUnread(value))
    }

    #[hks(name = "forceSkipUnread", effect = query)]
    fn force_skip_unread(context: &mut UiVmContext) -> Result<bool, NativeError> {
        Ok(context.values.preferences().reading.force_skip_unread)
    }
    #[hks(name = "setForceSkipUnread")]
    fn set_force_skip_unread(context: &mut UiVmContext, value: bool) -> Result<UiEffectHandle, NativeError> {
        change(context, PreferenceChange::ForceSkipUnread(value))
    }

    #[hks(name = "skipAfterChoice", effect = query)]
    fn skip_after_choice(context: &mut UiVmContext) -> Result<bool, NativeError> {
        Ok(context.values.preferences().reading.skip_after_choice)
    }
    #[hks(name = "setSkipAfterChoice")]
    fn set_skip_after_choice(context: &mut UiVmContext, value: bool) -> Result<UiEffectHandle, NativeError> {
        change(context, PreferenceChange::SkipAfterChoice(value))
    }

    #[hks(name = "autoAfterChoice", effect = query)]
    fn auto_after_choice(context: &mut UiVmContext) -> Result<bool, NativeError> {
        Ok(context.values.preferences().reading.auto_after_choice)
    }
    #[hks(name = "setAutoAfterChoice")]
    fn set_auto_after_choice(context: &mut UiVmContext, value: bool) -> Result<UiEffectHandle, NativeError> {
        change(context, PreferenceChange::AutoAfterChoice(value))
    }

    #[hks(name = "autoSkipRead", effect = query)]
    fn auto_skip_read(context: &mut UiVmContext) -> Result<bool, NativeError> {
        Ok(context.values.preferences().reading.auto_skip_read)
    }
    #[hks(name = "setAutoSkipRead")]
    fn set_auto_skip_read(context: &mut UiVmContext, value: bool) -> Result<UiEffectHandle, NativeError> {
        change(context, PreferenceChange::AutoSkipRead(value))
    }

    #[hks(name = "textOnlySkip", effect = query)]
    fn text_only_skip(context: &mut UiVmContext) -> Result<bool, NativeError> {
        Ok(context.values.preferences().reading.text_only_skip)
    }
    #[hks(name = "setTextOnlySkip")]
    fn set_text_only_skip(context: &mut UiVmContext, value: bool) -> Result<UiEffectHandle, NativeError> {
        change(context, PreferenceChange::TextOnlySkip(value))
    }

    #[hks(name = "theater", effect = query)]
    fn theater(context: &mut UiVmContext) -> Result<bool, NativeError> {
        Ok(context.values.preferences().reading.theater)
    }
    #[hks(name = "setTheater")]
    fn set_theater(context: &mut UiVmContext, value: bool) -> Result<UiEffectHandle, NativeError> {
        change(context, PreferenceChange::Theater(value))
    }

    #[hks(name = "skipTimeScale", effect = query)]
    fn skip_time_scale(context: &mut UiVmContext) -> Result<f64, NativeError> {
        Ok(f64::from(context.values.preferences().reading.skip_time_scale))
    }
    #[hks(name = "setSkipTimeScale")]
    fn set_skip_time_scale(context: &mut UiVmContext, value: f64) -> Result<UiEffectHandle, NativeError> {
        change(context, PreferenceChange::SkipTimeScale(value as f32))
    }
    #[hks(name = "autoVoice", effect = query)]
    fn auto_voice(context: &mut UiVmContext) -> Result<i64, NativeError> {
        use crate::storage::AutoVoice::*;
        Ok(match context.values.preferences().reading.auto_voice { Always => 0, NextVoiced => 1, Never => 2 })
    }
    #[hks(name = "setAutoVoice")]
    fn set_auto_voice(context: &mut UiVmContext, value: i64) -> Result<UiEffectHandle, NativeError> {
        use crate::storage::AutoVoice::*;
        change(context, PreferenceChange::AutoVoice(match value {
            0 => Always, 1 => NextVoiced, 2 => Never,
            _ => return Err(NativeError::message("auto voice policy must be 0, 1, or 2")),
        }))
    }
    #[hks(name = "speechAvailable", effect = query)]
    fn speech_available(context: &mut UiVmContext) -> Result<bool, NativeError> {
        Ok(context.values.preferences().speech_available)
    }
    #[hks(name = "speakUnvoiced", effect = query)]
    fn speak_unvoiced(context: &mut UiVmContext) -> Result<bool, NativeError> {
        Ok(context.values.preferences().speak_unvoiced)
    }
    #[hks(name = "setSpeakUnvoiced")]
    fn set_speak_unvoiced(context: &mut UiVmContext, enabled: bool) -> Result<UiEffectHandle, NativeError> {
        change(context, PreferenceChange::SpeakUnvoiced(enabled))
    }
    #[hks(name = "masterVolume", effect = query)]
    fn master_volume(context: &mut UiVmContext) -> Result<f64, NativeError> {
        Ok(f64::from(context.values.preferences().master_volume))
    }
    #[hks(name = "textInterval", effect = query)]
    fn text_interval(context: &mut UiVmContext) -> Result<ScriptDuration, NativeError> {
        ScriptDuration::from_seconds(f64::from(context.values.preferences().text_interval_seconds()))
            .map_err(|e| NativeError::message(e.to_string()))
    }
    #[hks(name = "setTextInterval")]
    fn set_text_interval(context: &mut UiVmContext, value: ScriptDuration) -> Result<UiEffectHandle, NativeError> {
        change(context, PreferenceChange::TextInterval(value.as_seconds() as f32))
    }
    #[hks(name = "autoDelay", effect = query)]
    fn auto_delay(context: &mut UiVmContext) -> Result<f64, NativeError> {
        Ok(f64::from(context.values.preferences().auto_delay))
    }
    #[hks(name = "fullscreen", effect = query)]
    fn fullscreen(context: &mut UiVmContext) -> Result<bool, NativeError> {
        Ok(context.values.preferences().fullscreen)
    }
    #[hks(name = "displayAvailable", effect = query)]
    fn display_available(context: &mut UiVmContext) -> Result<bool, NativeError> {
        Ok(context.values.preferences().display_available)
    }
    #[hks(name = "renderScale", effect = query)]
    fn render_scale(context: &mut UiVmContext) -> Result<f64, NativeError> {
        Ok(f64::from(context.values.preferences().render_scale))
    }
    #[hks(name = "setRenderScale")]
    fn set_render_scale(
        context: &mut UiVmContext,
        #[hks(
            label = "Render Scale",
            subtype = "multiplier",
            range(0.25, 4.0, step = 0.25, soft_min = 0.5, soft_max = 2.0, decimals = 2),
            seed = 1.0
        )]
        scale: f64,
    ) -> Result<UiEffectHandle, NativeError> {
        if !scale.is_finite() {
            return Err(NativeError::message(
                "render scale must be a finite positive number",
            ));
        }
        change(context, PreferenceChange::RenderScale(scale as f32))
    }
    #[hks(name = "setMasterVolume")]
    fn set_master_volume(
        context: &mut UiVmContext,
        value: f64,
    ) -> Result<UiEffectHandle, NativeError> {
        change(context, PreferenceChange::MasterVolume(value as f32))
    }
    #[hks(name = "setAutoDelay")]
    fn set_auto_delay(
        context: &mut UiVmContext,
        value: f64,
    ) -> Result<UiEffectHandle, NativeError> {
        change(context, PreferenceChange::AutoDelay(value as f32))
    }
    #[hks(name = "setFullscreen")]
    fn set_fullscreen(
        context: &mut UiVmContext,
        value: bool,
    ) -> Result<UiEffectHandle, NativeError> {
        change(context, PreferenceChange::Fullscreen(value))
    }
    #[hks(name = "setResolution")]
    fn set_resolution(
        context: &mut UiVmContext,
        width: u32,
        height: u32,
    ) -> Result<UiEffectHandle, NativeError> {
        change(context, PreferenceChange::Resolution { width, height })
    }
    #[hks(name = "setAutoDialogue")]
    fn set_auto_dialogue(
        context: &mut UiVmContext,
        enabled: bool,
    ) -> Result<UiEffectHandle, NativeError> {
        Ok(context.insert_effect(UiEffect::SetAutoDialogue(enabled)))
    }

    #[hks(name = "setFastForward")]
    fn set_fast_forward(
        context: &mut UiVmContext,
        enabled: bool,
    ) -> Result<UiEffectHandle, NativeError> {
        Ok(context.insert_effect(UiEffect::SetFastForward(enabled)))
    }
}

#[hiraku_script::hks_module("audio", effect = effect)]
mod settings_actions {
    use crate::{
        script::ui_vm::{UiEffectHandle, UiVmContext},
        ui::UiEffect,
    };
    use hiraku_script::native::NativeError;

    #[hks(name = "playVoice")]
    fn play_voice(context: &mut UiVmContext, name: String, volume: Option<f64>) -> Result<UiEffectHandle, NativeError> {
        if name.trim().is_empty() {
            return Err(NativeError::message("voice name must not be empty"));
        }
        let volume = crate::script::ui_vm::audio::gain(volume.unwrap_or(1.0))?;
        Ok(context.insert_effect(UiEffect::PlayVoice { name, volume }))
    }

    #[hks(name = "pauseVoice")]
    fn pause_voice(context: &mut UiVmContext) -> Result<UiEffectHandle, NativeError> {
        Ok(context.insert_effect(UiEffect::VoicePaused(true)))
    }

    #[hks(name = "resumeVoice")]
    fn resume_voice(context: &mut UiVmContext) -> Result<UiEffectHandle, NativeError> {
        Ok(context.insert_effect(UiEffect::VoicePaused(false)))
    }

    #[hks(name = "stopVoice")]
    fn stop_voice(context: &mut UiVmContext) -> Result<UiEffectHandle, NativeError> {
        Ok(context.insert_effect(UiEffect::StopVoice))
    }

    #[hks(name = "playBgm")]
    fn play_bgm(context: &mut UiVmContext, name: String, volume: Option<f64>) -> Result<UiEffectHandle, NativeError> {
        if name.trim().is_empty() {
            return Err(NativeError::message("music track name must not be empty"));
        }
        let volume = crate::script::ui_vm::audio::gain(volume.unwrap_or(1.0))?;
        Ok(context.insert_effect(UiEffect::PlayBgm { name, volume }))
    }

    #[hks(name = "stopBgm")]
    fn stop_bgm(context: &mut UiVmContext) -> Result<UiEffectHandle, NativeError> {
        Ok(context.insert_effect(UiEffect::StopBgm))
    }

    #[hks(name = "stopSfx")]
    fn stop_sfx(context: &mut UiVmContext, channel: String) -> Result<UiEffectHandle, NativeError> {
        if channel.trim().is_empty() {
            return Err(NativeError::message("sound channel must not be empty"));
        }
        Ok(context.insert_effect(UiEffect::StopSfx { channel }))
    }

    fn current_volume(context: &UiVmContext, channel: &str) -> f64 {
        let settings = context.values.preferences();
        match channel {
            "bgmVolume" => settings.bgm_volume.into(),
            "voiceVolume" => settings.voice_volume.into(),
            "sfxVolume" => settings.sfx_volume.into(),
            _ => 1.0,
        }
    }

    #[hks(name = "bgmVolume", effect = query)]
    fn bgm_volume(context: &mut UiVmContext) -> Result<f64, NativeError> {
        Ok(current_volume(context, "bgmVolume"))
    }

    #[hks(name = "voiceVolume", effect = query)]
    fn voice_volume(context: &mut UiVmContext) -> Result<f64, NativeError> {
        Ok(current_volume(context, "voiceVolume"))
    }

    #[hks(name = "sfxVolume", effect = query)]
    fn sfx_volume(context: &mut UiVmContext) -> Result<f64, NativeError> {
        Ok(current_volume(context, "sfxVolume"))
    }

    fn volume(
        context: &mut UiVmContext,
        channel: &str,
        value: f64,
    ) -> Result<UiEffectHandle, NativeError> {
        if !value.is_finite() || !(0.0..=1.0).contains(&value) {
            return Err(NativeError::message(
                "volume must be finite and between 0 and 1",
            ));
        }
        Ok(context.insert_effect(UiEffect::SetVolume {
            channel: channel.into(),
            value: value as f32,
        }))
    }

    #[hks(name = "setBgmVolume")]
    fn bgm(context: &mut UiVmContext, value: f64) -> Result<UiEffectHandle, NativeError> {
        volume(context, "bgmVolume", value)
    }

    #[hks(name = "setVoiceVolume")]
    fn voice(context: &mut UiVmContext, value: f64) -> Result<UiEffectHandle, NativeError> {
        volume(context, "voiceVolume", value)
    }

    #[hks(name = "setSfxVolume")]
    fn sfx(context: &mut UiVmContext, value: f64) -> Result<UiEffectHandle, NativeError> {
        volume(context, "sfxVolume", value)
    }

    #[hks(name = "characterVoiceVolume", effect = query)]
    fn character_voice_volume(context: &mut UiVmContext, character: String) -> Result<f64, NativeError> {
        Ok(context.values.preferences().character_voice_volume(&character).into())
    }

    #[hks(name = "setCharacterVoiceVolume")]
    fn set_character_voice_volume(
        context: &mut UiVmContext,
        character: String,
        value: f64,
    ) -> Result<UiEffectHandle, NativeError> {
        if character.trim().is_empty() {
            return Err(NativeError::message("character voice channel must not be empty"));
        }
        if !value.is_finite() || !(0.0..=1.0).contains(&value) {
            return Err(NativeError::message(
                "volume must be finite and between 0 and 1",
            ));
        }
        Ok(context.insert_effect(UiEffect::SetPreference(
            crate::storage::PreferenceChange::CharacterVoiceVolume {
                character,
                volume: value as f32,
            },
        )))
    }

    #[hks(name = "characterVoiceMuted", effect = query)]
    fn character_voice_muted(context: &mut UiVmContext, character: String) -> Result<bool, NativeError> {
        Ok(context.values.preferences().character_voice_muted(&character))
    }

    #[hks(name = "setCharacterVoiceMuted")]
    fn set_character_voice_muted(
        context: &mut UiVmContext,
        character: String,
        muted: bool,
    ) -> Result<UiEffectHandle, NativeError> {
        if character.trim().is_empty() {
            return Err(NativeError::message("character voice channel must not be empty"));
        }
        Ok(context.insert_effect(UiEffect::SetPreference(
            crate::storage::PreferenceChange::CharacterVoiceMuted { character, muted },
        )))
    }

    #[hks(name = "voiceEnabled", effect = query)]
    fn voice_enabled(context: &mut UiVmContext, name: String) -> Result<bool, NativeError> {
        if name.trim().is_empty() {
            return Ok(false);
        }
        Ok(context
            .values
            .voice_character(&name)
            .is_none_or(|character| !context.values.preferences().character_voice_muted(character)))
    }
}

#[hiraku_script::hks_module("story", effect = effect)]
mod story_actions {
    use crate::{
        script::{
            navigation::NavigationOptions,
            ui_vm::{UiEffectHandle, UiVmContext},
        },
        ui::UiEffect,
    };
    use hiraku_script::native::NativeError;

    #[hks]
    fn native_next(context: &mut UiVmContext) -> Result<UiEffectHandle, NativeError> {
        Ok(context.insert_effect(UiEffect::NextDialogue))
    }

    #[hks(name = "hideInterface")]
    fn hide_interface(context: &mut UiVmContext) -> Result<UiEffectHandle, NativeError> {
        Ok(context.insert_effect(UiEffect::HideInterface))
    }

    #[hks(name = "goto", effect = control, label = "Go To Script")]
    fn native_goto_story(
        context: &mut UiVmContext,
        #[hks(name = "target", label = "Target", asset = "script")] _target: hiraku_script::native::ModuleValue,
        #[hks(name = "options", label = "Options")] _options: Option<NavigationOptions>,
    ) -> Result<hiraku_script::native::Never, NativeError> {
        let _ = context;
        Err(NativeError::message(
            "story.goto is only available in an onClick execution",
        ))
    }
}

fn validate_phase_animation(
    phases: &[AnimationPhase],
    animation: AnimationSpec,
) -> Result<(), NativeError> {
    if phases.len() < 2 {
        return Err(NativeError::message(
            "phaseAnimator requires at least two phases",
        ));
    }
    animation.with_time(animation.seconds())?;
    if phases.iter().any(|phase| {
        let (rotation, scale, x, y) = phase.values();
        !rotation.is_finite()
            || !scale.is_finite()
            || scale < 0.0
            || !x.is_finite()
            || !y.is_finite()
    }) {
        return Err(NativeError::message(
            "animation phases require finite rotation/offset and non-negative finite scale",
        ));
    }
    Ok(())
}

pub(crate) fn decode_reactive_size_dim(value: &Value, label: &str) -> Result<Length, NativeError> {
    let Dim(len) = Dim::from_hks_value(value)?;
    len.validate_size(label)
}

pub(crate) fn decode_reactive_position_dim(value: &Value, label: &str) -> Result<Length, NativeError> {
    let Dim(len) = Dim::from_hks_value(value)?;
    len.validate_position(label)
}

pub(crate) fn finite_f32(value: f64, label: &str) -> Result<f32, NativeError> {
    let value = value as f32;
    value
        .is_finite()
        .then_some(value)
        .ok_or_else(|| NativeError::message(format!("{label} must be finite")))
}

pub(crate) fn non_negative(value: f64, label: &str) -> Result<f32, NativeError> {
    if !value.is_finite() || value < 0.0 {
        return Err(NativeError::message(format!(
            "{label} must be a non-negative number"
        )));
    }
    finite_f32(value, label)
}

pub(crate) fn positive(value: f64, label: &str) -> Result<f32, NativeError> {
    if !value.is_finite() || value <= 0.0 {
        return Err(NativeError::message(format!(
            "{label} must be greater than zero"
        )));
    }
    let value = finite_f32(value, label)?;
    if value == 0.0 {
        return Err(NativeError::message(format!(
            "{label} is too small to represent as a positive f32"
        )));
    }
    Ok(value)
}

fn color_component(value: f64) -> Result<f32, NativeError> {
    if !value.is_finite() || !(0.0..=1.0).contains(&value) {
        return Err(NativeError::message(
            "UI color components must be between 0 and 1",
        ));
    }
    Ok(value as f32)
}

/// Resolves a UI `.shader(...)`/`.track(...)` asset path against the mounting
/// UI. Windows embedding can produce `\` separators (for example inside a
/// packaged `.hdp`); asset and archive paths always use `/`.
pub(crate) fn resolve_ui_asset_path(origin: Option<&str>, path: &str) -> Result<String, NativeError> {
    let origin = origin.unwrap_or("").replace('\\', "/");
    let path = path.replace('\\', "/");
    bevy::asset::AssetPath::parse(&origin)
        .resolve_embed_str(&path)
        .map(|resolved| resolved.to_string().replace('\\', "/"))
        .map_err(|e| NativeError::message(e.to_string()))
}

#[cfg(test)]
mod asset_path_tests {
    use super::resolve_ui_asset_path;

    #[test]
    fn ui_shader_and_track_paths_normalize_windows_separators() {
        for (origin, path, expected) in [
            ("hdp://main.hdp/ui/title.hks", "..\\effects\\particle.wesl", "hdp://main.hdp/effects/particle.wesl"),
            ("hdp://main.hdp\\ui\\title.hks", "anim\\logo.track", "hdp://main.hdp/ui/anim/logo.track"),
            ("ui\\title.hks", "fx\\glow.wesl", "ui/fx/glow.wesl"),
            ("ui/title.hks", "fx/glow.wesl", "ui/fx/glow.wesl"),
        ] {
            let resolved = resolve_ui_asset_path(Some(origin), path).expect("resolves");
            assert_eq!(resolved, expected, "{origin} + {path}");
            assert!(!resolved.contains('\\'));
        }
        assert_eq!(resolve_ui_asset_path(None, "fx\\glow.wesl").unwrap(), "fx/glow.wesl");
    }
}

#[hiraku_script::hks_module("inputDevice", effect = query)]
mod input_device {
    use super::*;
    #[hks(name = "touchAvailable")]
    fn touch_available(context: &mut UiVmContext) -> Result<bool, NativeError> {
        Ok(context.values.preferences().touch_available)
    }
}

#[hiraku_script::hks_module("inputEvent", effect = query)]
mod input_event {
    use super::*;
    use hiraku_script::ScriptDuration;

    #[hks(name = "hasModifier")]
    fn has_modifier(context: &mut UiVmContext, name: String) -> Result<bool, NativeError> {
        context.modifiers.has_named(&name)
            .ok_or_else(|| NativeError::message(format!("unknown input modifier `{name}`")))
    }
    #[hks(name = "timestamp")]
    fn timestamp(context: &mut UiVmContext) -> Result<ScriptDuration, NativeError> {
        Ok(context.dispatch_time)
    }
    #[hks(name = "suppressShortcut", effect = effect)]
    fn suppress_shortcut(context: &mut UiVmContext, name: String, duration: ScriptDuration) -> Result<UiEffectHandle, NativeError> {
        if duration < ScriptDuration::ZERO { return Err(NativeError::message("shortcut suppression duration must be nonnegative")); }
        Ok(context.insert_effect(UiEffect::SuppressShortcut { name, duration }))
    }
}

pub(crate) fn ui_registry(values: &UiContext) -> NativeRegistry<UiVmContext> {
    registry_with_models(values, |_| true)
}

pub(super) fn registry_with_models(values: &UiContext, expose: impl Fn(&str) -> bool) -> NativeRegistry<UiVmContext> {
    let mut registry = NativeRegistry::new();
    registry
        .define_global(
            "input",
            crate::input::policy::InputPermissions::model_type(),
        )
        .expect("built-in input model must be defined once");
    Length::register_hks(&mut registry).expect("Length registration");
    Align::register_hks(&mut registry).expect("Align registration");
    Justify::register_hks(&mut registry).expect("Justify registration");
    Anchor::register_hks(&mut registry).expect("Anchor registration");
    Axis::register_hks(&mut registry).expect("Axis registration");
    ContentFit::register_hks(&mut registry).expect("ContentFit registration");
    UiViewport::register_hks(&mut registry).expect("UiViewport registration");
    crate::ui::ScrollAnchor::register_hks(&mut registry).expect("scroll anchor registration");
    UiTransition::register_hks(&mut registry).expect("UI transition registration");
    crate::ui::UiKeyframe::register_hks(&mut registry).expect("UI keyframe registration");
    crate::ui::UiHoverRect::register_hks(&mut registry).expect("hover rectangle registration");
    crate::ui::UiShaderKeyframe::register_hks(&mut registry)
        .expect("UI shader keyframe registration");
    crate::script::text::register_markup(&mut registry);
    register_animation_api(&mut registry)
        .expect("animation API registration must be internally consistent");
    NavigationResetValue::register_hks(&mut registry)
        .expect("navigation reset API registration must be internally consistent");
    // Register the nominal result type before compiling the HKS standard library.
    let ui_node = registry.define_type("UiNode");
    let ui_effect = registry.define_type("UiEffect");
    native_ui::register_hks(&mut registry)
        .expect("UI native primitives must be internally consistent");
    input_event::register_hks(&mut registry).expect("input event queries");
    input_device::register_hks(&mut registry).expect("input device queries");
    audio::register(&mut registry);
    for (old, replacement) in [
        ("fade", "transition(.fade).time(duration)"),
        ("fadeIn", "transition(.fade).time(duration)"),
        ("fadeOut", "transition(.fade).time(duration)"),
        ("contentFade", "contentTransition(.fade).time(duration)"),
    ] {
        registry
            .removed_selector("UiNode", old, replacement)
            .expect("removed UI timing selector must be unique");
    }
    for (name, help) in [
        (
            "after",
            "use .after(handler).time(duration), e.g. .after { ui.close() }.time(1s)",
        ),
        ("spin", "use .spin().time(duration), e.g. .spin().time(1s)"),
        (
            "pulse",
            "use .pulse().time(duration), e.g. .pulse().time(1s)",
        ),
        (
            "bob",
            "use .bob(distance).time(duration), e.g. .bob(8).time(1s)",
        ),
        ("time", "UI time requires Duration, e.g. .time(250ms)"),
    ] {
        registry
            .set_migration_hint(hiraku_script::native::stable_builtin_id(name), help)
            .expect("UI timing migration hint must target its registered selector");
    }
    // Preserve collection element types across the native boundary. The host
    // reads a Value, but authors see item<T>(List<T>, Int) -> T, never Any.
    let element = ScriptType::TypeParameter(registry.define_type("UiCollectionElement"));
    for (name, parameters, result) in [
        (
            "item",
            vec![ScriptType::List(Box::new(element.clone())), ScriptType::Int],
            element.clone(),
        ),
        (
            "count",
            vec![ScriptType::List(Box::new(element))],
            ScriptType::Int,
        ),
    ] {
        registry
            .set_signature(
                hiraku_script::native::stable_builtin_id(name),
                hiraku_script::FunctionSignature {
                    receiver: None,
                    parameters,
                    variadic: None,
                    result,
                    auto_bounds: Vec::new(),
                },
            )
            .expect("collection primitive is registered");
    }
    ui_actions::register_hks(&mut registry).expect("UI actions must be internally consistent");
    register_localization(&mut registry);
    font_queries::register_hks(&mut registry).expect("font UI API registers once");
    application_actions::register_hks(&mut registry).expect("application UI actions register once");
    profile_api::register_hks(&mut registry).expect("profile API must register once");
    let ui_node_ty = ScriptType::Named(ui_node);
    crate::script::capabilities::ui_roles::register_roles(&mut registry, ui_node_ty.clone());
    let allow_overlay_id = hiraku_script::native::stable_builtin_id("allowOverlay");
    let allow_overlay_target = ScriptType::Union(vec![
        ScriptType::Function,
        ScriptType::Callable {
            contexts: vec![ScriptType::Never],
            receiver: None,
            parameters: Vec::new(),
            result: Box::new(ui_node_ty.clone()),
        },
    ]);
    registry
        .set_signature(
            allow_overlay_id,
            hiraku_script::FunctionSignature {
                receiver: Some(ui_node_ty.clone()),
                parameters: vec![allow_overlay_target],
                variadic: None,
                result: ui_node_ty.clone(),
                auto_bounds: Vec::new(),
            },
        )
        .expect("UiNode.allowOverlay signature");
    let ui_open_id = hiraku_script::native::stable_builtin_id("ui.open");
    let ui_open_role_id = hiraku_script::native::stable_builtin_id("ui.openRole");
    let open_p_sym = registry.define_type("__ui_vm_open_P");
    let open_r_sym = registry.define_type("__ui_vm_open_R");
    let open_p = ScriptType::TypeParameter(open_p_sym);
    let open_r = ScriptType::TypeParameter(open_r_sym);
    let modal_pr = crate::script::capabilities::ui_roles::modal_script_type(
        &mut registry,
        open_p.clone(),
        open_r.clone(),
    );
    let modal_fn = ScriptType::Callable {
        contexts: vec![modal_pr],
        receiver: None,
        parameters: Vec::new(),
        result: Box::new(ui_node_ty),
    };
    let modal_role =
        crate::script::capabilities::ui_roles::role_script_type(&mut registry, modal_fn.clone());
    let open_bounds = vec![
        (open_p_sym, "Serialize".into()),
        (open_p_sym, "Deserialize".into()),
        (open_r_sym, "Serialize".into()),
        (open_r_sym, "Deserialize".into()),
    ];
    registry
        .set_signature(
            ui_open_id,
            hiraku_script::FunctionSignature {
                receiver: None,
                parameters: vec![modal_fn, open_p.clone()],
                variadic: None,
                result: ScriptType::Named(ui_effect),
                auto_bounds: open_bounds.clone(),
            },
        )
        .expect("UI open signature");
    registry
        .set_signature(
            ui_open_role_id,
            hiraku_script::FunctionSignature {
                receiver: None,
                parameters: vec![modal_role, open_p],
                variadic: None,
                result: ScriptType::Named(ui_effect),
                auto_bounds: open_bounds,
            },
        )
        .expect("UI openRole signature");
    let state_t_sym = registry.define_type("__ui_state_T");
    let state_t = ScriptType::TypeParameter(state_t_sym);
    registry
        .set_signature(
            hiraku_script::native::stable_builtin_id("ui.state"),
            hiraku_script::FunctionSignature {
                receiver: None,
                parameters: vec![ScriptType::String, state_t.clone()],
                variadic: None,
                result: state_t.clone(),
                auto_bounds: vec![
                    (state_t_sym, "Serialize".into()),
                    (state_t_sym, "Deserialize".into()),
                ],
            },
        )
        .expect("ui.state signature");
    registry
        .set_signature(
            hiraku_script::native::stable_builtin_id("ui.setState"),
            hiraku_script::FunctionSignature {
                receiver: None,
                parameters: vec![ScriptType::String, state_t],
                variadic: None,
                result: ScriptType::Unit,
                auto_bounds: vec![
                    (state_t_sym, "Serialize".into()),
                    (state_t_sym, "Deserialize".into()),
                ],
            },
        )
        .expect("ui.setState signature");
    registry
        .set_signature(
            hiraku_script::native::stable_builtin_id("__uiCloseRaw"),
            hiraku_script::FunctionSignature {
                receiver: None,
                parameters: vec![ScriptType::Any],
                variadic: None,
                result: ScriptType::Named(ui_effect),
                auto_bounds: Vec::new(),
            },
        )
        .expect("__uiCloseRaw signature");
    super::display::register(&mut registry);
    let complete_t = ScriptType::TypeParameter(registry.define_type("__ui_complete_T"));
    for (name, param_ty, handler) in [
        (
            "complete",
            complete_t,
            complete_ui
                as fn(&mut UiVmContext, &hiraku_script::BuiltinCall) -> Result<Value, NativeError>,
        ),
        ("close", ScriptType::Unit, close_ui),
    ] {
        let close = registry
            .register_selector_raw_fn("ui", name, hiraku_script::NativeEffect::Effect, handler)
            .expect("UI result primitive is unique");
        registry
            .set_signature(
                close,
                hiraku_script::FunctionSignature {
                    receiver: None,
                    parameters: vec![param_ty],
                    variadic: None,
                    result: ScriptType::Named(ui_effect),
                    auto_bounds: Vec::new(),
                },
            )
            .expect("UI close signature is registered");
    }
    preference_actions::register_hks(&mut registry).expect("preference API registers once");
    super::playback_preferences::register(&mut registry);
    clock_queries::register_hks(&mut registry).expect("clock queries register once");
    crate::script::storage_api::register(&mut registry);
    super::slot_actions::register(&mut registry);
    history_actions::register_hks(&mut registry).expect("history API registers once");
    settings_actions::register_hks(&mut registry)
        .expect("settings actions must be internally consistent");
    story_actions::register_hks(&mut registry)
        .expect("story actions must be internally consistent");
    registry
        .set_raw_param_names(hiraku_script::native::stable_builtin_id("item"), ["list", "index"])
        .expect("item param names");
    registry
        .set_raw_param_names(hiraku_script::native::stable_builtin_id("count"), ["list"])
        .expect("count param names");
    registry
        .set_raw_param_names(hiraku_script::native::stable_builtin_id("ui.state"), ["key", "initial"])
        .expect("ui.state param names");
    registry
        .set_raw_param_names(hiraku_script::native::stable_builtin_id("ui.setState"), ["key", "value"])
        .expect("ui.setState param names");
    registry
        .set_raw_param_names(hiraku_script::native::stable_builtin_id("ui.complete"), ["value"])
        .expect("ui.complete param names");
    registry
        .set_raw_param_names(hiraku_script::native::stable_builtin_id("ui.close"), ["value"])
        .expect("ui.close param names");
    let overlay_target_param = || {
        vec![
            hiraku_script::NativeParamAuthoringMeta::from_rust_ident("component")
                .with_display_label("Component"),
        ]
    };
    registry
        .set_authoring_metadata(
            allow_overlay_id,
            hiraku_script::NativeAuthoringMeta::new()
                .with_display_label("Allow Overlay")
                .with_fluent(hiraku_script::NativeFluentMeta {
                    group: Some("Screen".into()),
                    repeatable: true,
                    order: Some(90),
                })
                .with_parameters(overlay_target_param()),
        )
        .expect("allowOverlay authoring metadata");
    let ui_open_comp = || {
        hiraku_script::NativeParamAuthoringMeta::from_rust_ident("component")
            .with_display_label("Component")
    };
    let ui_open_role_param = || {
        hiraku_script::NativeParamAuthoringMeta::from_rust_ident("role")
            .with_display_label("Role")
    };
    let ui_open_props = || {
        hiraku_script::NativeParamAuthoringMeta::from_rust_ident("props")
            .with_display_label("Props")
    };
    registry
        .set_authoring_metadata(
            ui_open_id,
            hiraku_script::NativeAuthoringMeta::new()
                .with_display_label("Open UI")
                .with_category("ui")
                .with_parameters(vec![ui_open_comp(), ui_open_props()]),
        )
        .expect("ui.open authoring metadata");
    registry
        .set_authoring_metadata(
            ui_open_role_id,
            hiraku_script::NativeAuthoringMeta::new()
                .with_display_label("Open UI Role")
                .with_category("ui")
                .with_parameters(vec![ui_open_role_param(), ui_open_props()]),
        )
        .expect("ui.openRole authoring metadata");
    registry
        .define_global(
            "time",
            ScriptType::Record(BTreeMap::from([
                ("elapsedSeconds".to_string(), ScriptType::Duration),
                ("unixSeconds".to_string(), ScriptType::Duration),
            ])),
        )
        .expect("built-in UI time model must be defined once");
    crate::script::capabilities::system_time::register_ui(&mut registry);
    registry
        .define_global(
            "dialogue",
            ScriptType::Record(BTreeMap::from([
                ("speaker".to_string(), ScriptType::String),
                ("text".to_string(), ScriptType::String),
                ("secondaryText".to_string(), ScriptType::String),
                ("voice".into(), ScriptType::String),
                ("summary".into(), ScriptType::String),
                ("visible".to_string(), ScriptType::Bool),
                ("previouslyRead".to_string(), ScriptType::Bool),
                ("revealedCharacters".to_string(), ScriptType::Int),
                ("secondaryRevealedCharacters".to_string(), ScriptType::Int),
                ("fullyRevealed".to_string(), ScriptType::Bool),
                ("canAdvance".to_string(), ScriptType::Bool),
                ("autoEnabled".to_string(), ScriptType::Bool),
                ("fastForwardEnabled".to_string(), ScriptType::Bool),
            ])),
        )
        .expect("built-in dialogue model must be defined once");
    registry
        .define_global(
            "history",
            ScriptType::Record(BTreeMap::from([
                (
                    "entries".into(),
                    ScriptType::List(Box::new(ScriptType::Record(BTreeMap::from([
                        ("id".into(), ScriptType::Int),
                        ("canRollback".into(), ScriptType::Bool),
                        ("speaker".into(), ScriptType::String),
                        ("text".into(), ScriptType::String),
                        ("secondaryText".into(), ScriptType::String),
                        ("voice".into(), ScriptType::String),
                        ("summary".into(), ScriptType::String),
                    ])))),
                ),
                ("text".into(), ScriptType::String),
                ("currentSceneTitles".into(), ScriptType::List(Box::new(ScriptType::String))),
                ("scenes".into(), ScriptType::List(Box::new(ScriptType::Record(BTreeMap::from([
                    ("id".into(), ScriptType::Int),
                    ("titles".into(), ScriptType::List(Box::new(ScriptType::String))),
                    ("canRollback".into(), ScriptType::Bool),
                ]))))),
                ("canPreviousScene".into(), ScriptType::Bool),
                ("canPreviousChoice".into(), ScriptType::Bool),
                ("canNextScene".into(), ScriptType::Bool),
                ("canNextChoice".into(), ScriptType::Bool),
            ])),
        )
        .expect("history schema must not depend on whether it currently has entries");
    registry
        .define_global(
            "choice",
            ScriptType::Record(BTreeMap::from([
                ("prompt".into(), ScriptType::String),
                (
                    "options".into(),
                    ScriptType::List(Box::new(ScriptType::String)),
                ),
                (
                    "enabled".into(),
                    ScriptType::List(Box::new(ScriptType::Bool)),
                ),
                (
                    "parameters".into(),
                    ScriptType::Map(Box::new(ScriptType::String), Box::new(ScriptType::Any)),
                ),
            ])),
        )
        .expect("choice schema must not depend on a currently open choice");
    for (name, value) in values.story_values() {
        if matches!(
            name.as_str(),
            "time" | "dialogue" | "history" | "input" | "choice"
        ) || !expose(name) {
            continue;
        }
        registry
            .define_global(name, stored_value_type(value))
            .expect("UI context keys must be unique");
    }
    if values.custom_modules().has_ui_functions() {
        values
            .custom_modules()
            .apply_to_ui_registry(&mut registry)
            .expect("pre-validated custom UI modules must register cleanly");
    }
    registry
}

fn stored_value_type(value: &StoredValue) -> ScriptType {
    match value {
        StoredValue::Bool(_) => ScriptType::Bool,
        StoredValue::Int(_) => ScriptType::Int,
        StoredValue::UInt(_) => ScriptType::UInt,
        StoredValue::Float(_) => ScriptType::Float,
        StoredValue::Duration(_) => ScriptType::Duration,
        StoredValue::String(_) => ScriptType::String,
        StoredValue::Array(values) => {
            let mut types = values.iter().map(stored_value_type);
            let first = types.next().unwrap_or(ScriptType::Any);
            let element = if types.all(|ty| ty == first) {
                first
            } else {
                ScriptType::Any
            };
            ScriptType::List(Box::new(element))
        }
        StoredValue::Map(values) => ScriptType::Record(
            values
                .iter()
                .map(|(name, value)| (name.clone(), stored_value_type(value)))
                .collect(),
        ),
    }
}
#[hiraku_script::hks_module("profile", effect = effect)]
mod profile_api {
    use crate::script::ui_vm::UiVmContext;
    use hiraku_script::{Value, native::NativeError};
    #[hks(name = "read_raw", effect = query)]
    fn read_raw(
        context: &mut UiVmContext,
        key: String,
    ) -> Result<Option<Value>, NativeError> {
        let stored = if context.read_mode != crate::storage::ui_queries::ReadMode::Blocking {
            crate::storage::ui_queries::profile_record(&key, context.read_mode)?
                .map(|value| hiraku_script::persistence::from_value(value, &context.symbols))
                .transpose()
        } else {
            crate::storage::profile::read_object(&key, &context.symbols)
        }.map_err(NativeError::message)?;
        if let Some(reads) = &mut context.profile_reads {
            reads.record(key, stored.as_ref());
        }
        Ok(stored)
    }
    #[hks(name = "write_any", replay = skip)]
    fn write_any(context: &mut UiVmContext, key: String, value: Value) -> Result<(), NativeError> {
        crate::storage::profile::write_object(&key, &value, &context.symbols)
            .map_err(NativeError::message)
    }
}

#[hiraku_script::hks_module("fonts", effect = query)]
mod font_queries {
    use super::{NativeError, UiVmContext};

    #[hks(name = "fixedPitchFamilies")]
    fn fixed_pitch_families(ctx: &mut UiVmContext, sample: String) -> Result<Vec<String>, NativeError> {
        // Nominal glyphs from the faces themselves, never fallback or a claim about an entire script.
        Ok(ctx.values.fixed_pitch_families(&sample))
    }

    #[hks(name = "measureWidth")]
    fn measure_width(
        ctx: &mut UiVmContext,
        text: String,
        font_size: f64,
        family: Option<String>,
    ) -> Result<f64, NativeError> {
        if !font_size.is_finite() || font_size < 0.0 {
            return Err(NativeError::message(
                "font size must be a non-negative finite number",
            ));
        }
        Ok(ctx.values.measure_text_width(&text, font_size, family.as_deref()))
    }
}

/// `localization.lang` is a static property: reading returns the active
/// language id, assignment switches every presented text to that language.
/// `localization.languages()` lists the ids and display names authors declared.
fn register_localization(registry: &mut NativeRegistry<UiVmContext>) {
    use hiraku_script::{FunctionSignature, NativeEffect};
    let signature = |parameters, result| FunctionSignature { receiver: None, parameters, variadic: None, result, auto_bounds: Vec::new() };
    let get = registry.register_raw_fn("localization::get#lang", NativeEffect::Query, |ctx: &mut UiVmContext, _| {
        Ok(Value::String(ctx.values.localization.language().to_owned()))
    }).expect("localization getter registers once");
    registry.set_signature(get, signature(vec![], ScriptType::String)).expect("localization getter signature");
    let set = registry.register_raw_fn("localization::set#lang", NativeEffect::Effect, |ctx: &mut UiVmContext, call| {
        let [language] = call.arguments.as_slice() else {
            return Err(NativeError::Arity { expected: 1, actual: call.arguments.len() });
        };
        let Value::String(language) = &language.value else { return Err(NativeError::TypeMismatch("String")) };
        let declared = ctx.values.localization.settings()
            .is_some_and(|settings| settings.languages.iter().any(|candidate| candidate.id == *language));
        if !declared {
            return Err(NativeError::message(format!("language `{language}` is not declared in settings.hson `localization.languages`")));
        }
        ctx.insert_effect(UiEffect::SetPreference(crate::storage::PreferenceChange::Language(language.clone())));
        Ok(Value::Unit)
    }).expect("localization setter registers once");
    registry.set_signature(set, signature(vec![ScriptType::String], ScriptType::Unit)).expect("localization setter signature");
    let optional = ScriptType::Optional(Box::new(ScriptType::String));
    let get = registry.register_raw_fn("localization::get#secondary", NativeEffect::Query, |ctx: &mut UiVmContext, _| {
        Ok(Value::Optional(ctx.values.localization.secondary_language().map(|id| Box::new(Value::String(id.to_owned())))))
    }).expect("secondary language getter registers once");
    registry.set_signature(get, signature(vec![], optional.clone())).expect("secondary language getter signature");
    let set = registry.register_raw_fn("localization::set#secondary", NativeEffect::Effect, |ctx: &mut UiVmContext, call| {
        let [language] = call.arguments.as_slice() else {
            return Err(NativeError::Arity { expected: 1, actual: call.arguments.len() });
        };
        let value = match &language.value {
            Value::Optional(None) => None,
            Value::Optional(Some(value)) => Some(value.as_ref()),
            value => Some(value),
        };
        let language = match value {
            None => None,
            Some(Value::String(id)) => Some(id.clone()),
            Some(_) => return Err(NativeError::TypeMismatch("String?")),
        };
        if let Some(language) = &language
            && !ctx.values.localization.settings().is_some_and(|settings| settings.languages.iter().any(|candidate| candidate.id == *language))
        {
            return Err(NativeError::message(format!("language `{language}` is not declared in settings.hson `localization.languages`")));
        }
        ctx.insert_effect(UiEffect::SetPreference(crate::storage::PreferenceChange::SecondaryLanguage(language)));
        Ok(Value::Unit)
    }).expect("secondary language setter registers once");
    registry.set_signature(set, signature(vec![optional], ScriptType::Unit)).expect("secondary language setter signature");
    let languages = registry.register_selector_raw_fn("localization", "languages", NativeEffect::Query, |ctx: &mut UiVmContext, _| {
        let languages = ctx.values.localization.settings().map_or(&[][..], |settings| settings.languages.as_slice());
        Ok(Value::List(languages.iter().map(|language| Value::Map(hiraku_script::IndexMap::from([
            ("id".to_string(), Value::String(language.id.clone())),
            ("name".to_string(), Value::String(language.name.clone())),
        ]))).collect()))
    }).expect("localization languages register once");
    let entry = ScriptType::Record(BTreeMap::from([
        ("id".to_string(), ScriptType::String),
        ("name".to_string(), ScriptType::String),
    ]));
    registry.set_signature(languages, signature(vec![], ScriptType::List(Box::new(entry)))).expect("localization languages signature");
}
