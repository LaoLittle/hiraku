use hiraku_script::{Value, native::{NativeError, NativeRegistry}};
use crate::script::capabilities::{StoryHostContext, StoryEffect};
use crate::script::storage_api::{StorageHost, StorageMode, StorageMutation};

const STORAGE_OPERATION_KIND: u32 = 190;

pub(crate) fn register(registry: &mut NativeRegistry<StoryHostContext>) {
    crate::script::storage_api::register(registry);
    // Story-owned policy. This does not write or create a slot; the host
    // publishes one stable checkpoint only when the player actually leaves.
    let policy = registry.register_selector_fn(
        "storage", "setSuspendSlot", hiraku_script::NativeEffect::Effect,
        |host: &mut StoryHostContext, slot: Option<String>| -> Result<(), NativeError> {
            if let Some(key) = &slot {
                crate::storage::sanitize_slot_name(key).map_err(|e| NativeError::message(e.to_string()))?;
            }
            if host.suspend_slot.as_deref().map(String::as_str) != slot.as_deref() {
                host.suspend_slot = slot.map(std::sync::Arc::new);
            }
            Ok(())
        },
    ).expect("story suspend policy registers once");
    registry.require_capability(policy, "storage.story.blocking").expect("story-only suspend policy");
    registry.set_authoring_metadata(
        policy,
        hiraku_script::NativeAuthoringMeta::new()
            .with_display_label("Set Suspend Slot")
            .with_category("storage")
            .with_parameters(vec![
                hiraku_script::NativeParamAuthoringMeta::from_rust_ident("slot")
                    .with_is_option(true)
                    .with_display_label("Slot"),
            ]),
    ).expect("suspend policy authoring metadata");
    registry.removed_selector("story", "save", "use storage.save(slot)")
        .expect("removed story persistence selector is unique");
}

impl StorageHost for StoryHostContext {
    type Receipt = ();
    const MODE: StorageMode = StorageMode::StoryBlocking;

    fn query_mode(&self) -> crate::storage::ui_queries::ReadMode {
        if self.storage_blocking { crate::storage::ui_queries::ReadMode::Blocking }
        else { crate::storage::ui_queries::ReadMode::Cached }
    }

    fn storage_mutation(&mut self, mutation: StorageMutation, slot: String)
        -> Result<(), NativeError> {
        let effect = match mutation {
            StorageMutation::Save => StoryEffect::SaveSlot(slot),
            StorageMutation::Load => StoryEffect::LoadSlot(slot),
            StorageMutation::Delete => StoryEffect::DeleteSlot(slot),
        };
        let operation = self.submit_operation([effect], Value::Unit)?;
        self.register_operation_kind(operation, STORAGE_OPERATION_KIND)?;
        self.await_operation(operation)
    }
}
