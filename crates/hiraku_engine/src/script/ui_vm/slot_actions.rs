//! File-manager operations act on published saves, never on the profile store.
use super::UiVmContext;
use crate::{storage::{SlotDetails, SlotTransfer}, ui::UiEffect};
use hiraku_script::{NativeEffect, NativeReplayPolicy, ScriptType, Value, native::{HksScriptType, IntoHksValue, NativeError, NativeRegistry}};
use crate::storage::ui_queries::SlotView;

impl HksScriptType for SlotView {
    fn hks_script_type<C>(registry: &mut NativeRegistry<C>) -> ScriptType {
        let optional = Option::<String>::hks_script_type(registry);
        let details = SlotDetails::hks_script_type(registry);
        ScriptType::Record([
            ("indexed".into(), ScriptType::Bool),
            ("occupied".into(), ScriptType::Bool),
            ("thumbnail".into(), optional.clone()),
            ("problem".into(), optional),
            ("details".into(), details),
        ].into_iter().collect())
    }
}

impl IntoHksValue for SlotView {
    fn into_hks_value(self) -> Value {
        Value::Map([
            ("indexed".into(), Value::Bool(self.indexed)),
            ("occupied".into(), Value::Bool(self.occupied)),
            ("thumbnail".into(), self.thumbnail.into_hks_value()),
            ("problem".into(), self.problem.into_hks_value()),
            ("details".into(), self.details.into_hks_value()),
        ].into_iter().collect())
    }
}

impl HksScriptType for SlotDetails {
    fn hks_script_type<C>(_: &mut NativeRegistry<C>) -> ScriptType {
        ScriptType::Record(["title", "speaker", "line", "voice", "comment"].into_iter()
            .map(|name| (name.into(), ScriptType::String)).collect())
    }
}

impl IntoHksValue for SlotDetails {
    fn into_hks_value(self) -> Value {
        Value::Map([("title", self.title), ("speaker", self.speaker), ("line", self.line), ("voice", self.voice), ("comment", self.comment)]
            .into_iter().map(|(name, value)| (name.into(), Value::String(value))).collect())
    }
}

pub(super) fn register(registry: &mut NativeRegistry<UiVmContext>) {
    let peek = registry.register_selector_fn("storage", "peekSlot", NativeEffect::Query,
        |_: &mut UiVmContext, slot: String| crate::storage::ui_queries::peek_slot(&slot)
    ).expect("slot presentation query registers once");
    registry.require_capability(peek, "storage.read").expect("slot query capability");
    registry.set_raw_param_names(peek, ["slot"]).expect("peekSlot param names");
    let details = registry.register_selector_fn("storage", "details", NativeEffect::Query,
        |context: &mut UiVmContext, slot: String| crate::storage::ui_queries::details(&slot, context.read_mode)
    ).expect("slot details query registers once");
    registry.require_capability(details, "storage.read").expect("slot query capability");
    registry.set_raw_param_names(details, ["slot"]).expect("details param names");
    let configure = |registry: &mut NativeRegistry<UiVmContext>, builtin| {
        registry.require_capability(builtin, "storage.ui.queued").expect("queued storage capability");
        registry.set_replay_policy(builtin, NativeReplayPolicy::Skip).expect("slot mutations do not repeat during replay");
    };
    for (name, second_param, make_effect) in [
        ("saveTitled", "title", (|slot, title| UiEffect::SaveTitled { slot, title }) as fn(String, String) -> UiEffect),
        ("setComment", "comment", |slot, comment| UiEffect::SetSlotComment { slot, comment }),
    ] {
        let builtin = registry.register_selector_fn("storage", name, NativeEffect::Effect,
            move |context: &mut UiVmContext, slot: String, argument: String| {
                hiraku_storage::validate_key(&slot).map_err(|error| NativeError::message(error.to_string()))?;
                Ok::<_, NativeError>(context.insert_effect(make_effect(slot, argument)))
            }).expect("slot annotation mutation registers once");
        configure(registry, builtin);
        registry.set_raw_param_names(builtin, ["slot", second_param]).expect("slot annotation param names");
    }
    for (name, operation) in [("copy", SlotTransfer::Copy), ("move", SlotTransfer::Move)] {
        let builtin = registry.register_selector_fn("storage", name, NativeEffect::Effect,
            move |context: &mut UiVmContext, source: String, destination: String| {
                operation.validate(&source, &destination).map_err(|error| NativeError::message(error.to_string()))?;
                Ok::<_, NativeError>(context.insert_effect(UiEffect::TransferSave { operation, source, destination }))
            }).expect("slot transfer registers once");
        configure(registry, builtin);
        registry.set_raw_param_names(builtin, ["source", "destination"]).expect("slot transfer param names");
    }
}
