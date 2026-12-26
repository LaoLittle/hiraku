use hiraku_script::{Value, runtime::TemplateValue};
use hiraku_text::{TextError, template::{LocalizableText, Template, TextSnapshot, TextValue}};
use std::sync::Arc;

pub(super) fn register_markup<C: 'static>(registry: &mut hiraku_script::native::NativeRegistry<C>) {
    use hiraku_script::{FunctionSignature, NativeEffect, ScriptType, native::NativeError};
    let id = registry.register_selector_raw_fn("richText", "literal", NativeEffect::Pure, |_, call| {
        let [text] = call.arguments.as_slice() else {
            return Err(NativeError::Arity { expected: 1, actual: call.arguments.len() });
        };
        let Value::String(text) = &text.value else {
            return Err(NativeError::TypeMismatch("string"));
        };
        Ok(Value::String(hiraku_text::literal(text)))
    }).expect("rich text literal constructor");
    registry.set_signature(id, FunctionSignature {
        receiver: None, parameters: vec![ScriptType::String], variadic: None, result: ScriptType::String,
        auto_bounds: Vec::new(),
    }).expect("rich text literal signature");
    registry.set_raw_param_names(id, ["text"]).expect("rich text literal param names");
    let id = registry.register_selector_raw_fn("richText", "withFamily", NativeEffect::Pure, |_, call| {
        let [family, body] = call.arguments.as_slice() else {
            return Err(NativeError::Arity { expected: 2, actual: call.arguments.len() });
        };
        let (Value::String(family), Value::String(body)) = (&family.value, &body.value) else {
            return Err(NativeError::TypeMismatch("two strings"));
        };
        Ok(Value::String(hiraku_text::with_family(family, body)))
    }).expect("rich text family constructor");
    registry.set_signature(id, FunctionSignature {
        receiver: None, parameters: vec![ScriptType::String, ScriptType::String], variadic: None, result: ScriptType::String,
        auto_bounds: Vec::new(),
    }).expect("rich text family signature");
    registry.set_raw_param_names(id, ["family", "body"]).expect("rich text family param names");

    let locale = registry.register_raw_fn("system::get#locale", NativeEffect::Query, |_, _| {
        Ok(Value::String(crate::localization::system_locale()))
    }).expect("system.locale getter registers once");
    registry.set_signature(locale, FunctionSignature {
        receiver: None, parameters: Vec::new(), variadic: None, result: ScriptType::String,
        auto_bounds: Vec::new(),
    }).expect("system.locale signature");

    let starts_with = registry.register_raw_fn("startsWith", NativeEffect::Pure, |_, call| {
        let Some(Value::String(receiver)) = call.receiver.as_ref() else {
            return Err(NativeError::TypeMismatch("String"));
        };
        let [prefix] = call.arguments.as_slice() else {
            return Err(NativeError::Arity { expected: 1, actual: call.arguments.len() });
        };
        let Value::String(prefix) = &prefix.value else {
            return Err(NativeError::TypeMismatch("String"));
        };
        Ok(Value::Bool(receiver.starts_with(prefix.as_str())))
    }).expect("String.startsWith registers once");
    registry.set_signature(starts_with, FunctionSignature {
        receiver: Some(ScriptType::String),
        parameters: vec![ScriptType::String],
        variadic: None,
        result: ScriptType::Bool,
        auto_bounds: Vec::new(),
    }).expect("String.startsWith signature");
    registry.set_raw_param_names(starts_with, ["prefix"]).expect("String.startsWith param names");
}

pub(crate) struct RecordedText {
    pub text: LocalizableText,
    pub rendered: String,
}

/// Freeze a template's captured `#env` values and render it in the active
/// language. The frozen record can be rendered again after a language switch.
pub(crate) fn render(
    value: &TemplateValue,
    localization: &crate::localization::Localization,
) -> Result<(LocalizableText, String), TextError> {
    let context = TextSnapshot {
        values: value
            .captures
            .iter()
            .map(|(path, value)| (path.clone(), Arc::new(text_value(value))))
            .collect(),
    };
    let text = LocalizableText {
        key: value.id.clone(),
        source: value.source.clone(),
        context: Arc::new(context),
    };
    let rendered = render_text(&text, localization)?;
    Ok((text, rendered))
}

/// A broken translation falls back to the compiler-checked original text
/// instead of stopping the story; `hiraku-cli i18n check` reports it ahead of time.
pub(crate) fn render_text(
    text: &LocalizableText,
    localization: &crate::localization::Localization,
) -> Result<String, TextError> {
    let translated = localization.translate(text.key.as_deref(), &text.source);
    if !std::ptr::eq(translated, text.source.as_str()) {
        match render_source(translated, &text.context) {
            Ok(rendered) => return Ok(rendered),
            Err(error) => crate::script::emit_script_diagnostic(
                &format!("translation `{}` ({}) is invalid", text.key.as_deref().unwrap_or_default(), localization.language()),
                &error.to_string(),
            ),
        }
    }
    render_source(&text.source, &text.context)
}

fn render_source(source: &str, context: &TextSnapshot) -> Result<String, TextError> {
    let template = Template::parse(source)?;
    Ok(if template.env_paths().next().is_none() {
        source.to_owned()
    } else {
        template.render(context)?.to_markup()
    })
}

/// Story text is rendered in the scripts' own language: effects, replay
/// journals and saves stay language-independent. Presentation translates the
/// recorded text (see `DialogueHistoryState::present`).
pub(super) fn evaluate_recorded(
    value: &TemplateValue,
    records: &mut Vec<RecordedText>,
) -> Result<String, TextError> {
    let (text, rendered) = render(value, &crate::localization::Localization::default())?;
    if records.len() >= 64 {
        records.remove(0);
    }
    records.push(RecordedText {
        text,
        rendered: rendered.clone(),
    });
    Ok(rendered)
}

fn text_value(value: &Value) -> TextValue {
    match value {
        Value::Bool(value) => TextValue::Bool(*value),
        Value::Int(value) => TextValue::Int(*value),
        Value::UInt(value) => TextValue::UInt(*value),
        Value::Number(value) => TextValue::Float(*value),
        Value::String(value) => TextValue::String(value.clone()),
        Value::Optional(None) => TextValue::Null,
        Value::Optional(Some(value)) | Value::Typed { value, .. } => text_value(value),
        _ => TextValue::Opaque,
    }
}

#[cfg(test)]
mod tests ;
