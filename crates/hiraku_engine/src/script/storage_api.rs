//! One storage contract, with explicit blocking Story and queued UI execution modes.
use hiraku_script::native::{HksScriptType, IntoHksValue, NativeError, NativeRegistry};
use hiraku_script::{NativeEffect, NativeReplayPolicy};

#[derive(Clone, Copy)]
pub(super) enum StorageMutation {
    Save,
    Load,
    Delete,
}

#[derive(Clone, Copy)]
pub(super) enum StorageMode {
    StoryBlocking,
    UiQueued,
}

pub(super) trait StorageHost: Sized + 'static {
    type Receipt: HksScriptType + IntoHksValue;
    const MODE: StorageMode;
    fn query_mode(&self) -> crate::storage::ui_queries::ReadMode {
        crate::storage::ui_queries::ReadMode::Blocking
    }
    fn storage_mutation(&mut self, mutation: StorageMutation, slot: String)
        -> Result<Self::Receipt, NativeError>;
}

fn validate_slot(slot: String) -> Result<String, NativeError> {
    hiraku_storage::validate_key(&slot)
        .map_err(|error| NativeError::message(error.to_string()))?;
    Ok(slot)
}

pub(super) fn register<C: StorageHost>(registry: &mut NativeRegistry<C>) {
    let (effect, capability) = match C::MODE {
        StorageMode::StoryBlocking => (NativeEffect::Control, "storage.story.blocking"),
        StorageMode::UiQueued => (NativeEffect::Effect, "storage.ui.queued"),
    };
    for (name, mutation) in [
        ("save", StorageMutation::Save),
        ("load", StorageMutation::Load),
        ("delete", StorageMutation::Delete),
    ] {
        let builtin = registry.register_selector_fn("storage", name, effect,
            move |context: &mut C, slot: String| {
                context.storage_mutation(mutation, validate_slot(slot)?)
            }).expect("storage mutation registers once");
        registry.require_capability(builtin, capability).expect("storage mode capability");
        registry.set_replay_policy(builtin, NativeReplayPolicy::Skip)
            .expect("durable storage mutations are not repeated during replay");
        registry.set_raw_param_names(builtin, ["slot"]).expect("storage mutation param names");
    }
    let builtin = registry.register_selector_fn(
        "storage", "exists", NativeEffect::Query, exists::<C>,
    ).expect("storage existence query registers once");
    registry.require_capability(builtin, "storage.read").expect("storage query capability");
    registry.set_raw_param_names(builtin, ["slot"]).expect("storage.exists param names");
    for (name, query) in [
        ("thumbnail", thumbnail as fn(&mut C, String) -> Result<Option<String>, NativeError>),
        ("problem", problem as fn(&mut C, String) -> Result<Option<String>, NativeError>),
    ] {
        let builtin = registry.register_selector_fn("storage", name, NativeEffect::Query, query)
            .expect("storage optional query registers once");
        registry.require_capability(builtin, "storage.read").expect("storage query capability");
        registry.set_raw_param_names(builtin, ["slot"]).expect("storage query param names");
    }
}

fn exists<C: StorageHost>(context: &mut C, slot: String) -> Result<bool, NativeError> {
    let slot = validate_slot(slot)?;
    if context.query_mode() != crate::storage::ui_queries::ReadMode::Blocking {
        return crate::storage::ui_queries::exists(&slot, context.query_mode());
    }
    crate::storage::save_slot_exists(&slot)
        .map_err(|error| NativeError::message(error.to_string()))
}

fn thumbnail<C: StorageHost>(context: &mut C, slot: String) -> Result<Option<String>, NativeError> {
    let slot = validate_slot(slot)?;
    if context.query_mode() != crate::storage::ui_queries::ReadMode::Blocking {
        return crate::storage::ui_queries::thumbnail(&slot, context.query_mode());
    }
    crate::storage::ui_queries::thumbnail_result(&slot, crate::storage::has_save_thumbnail(&slot))
}

fn problem<C: StorageHost>(context: &mut C, slot: String) -> Result<Option<String>, NativeError> {
    let slot = validate_slot(slot)?;
    if context.query_mode() != crate::storage::ui_queries::ReadMode::Blocking {
        return crate::storage::ui_queries::problem(&slot, context.query_mode());
    }
    crate::storage::save_slot_error(&slot)
        .map_err(|error| NativeError::message(error.to_string()))
}

#[cfg(test)]
mod tests ;
