//! Overlay builders commit to instance-owned handles and real request-owned waits.
use super::{StoryHostContext, StoryEffect, StoryNativeHost, StoryNativeHostSnapshot};
use hiraku_script::{BuiltinCall, ScriptDuration, ScriptType, Value};
use hiraku_script::native::{HksScriptType, NativeError, NativeRegistry};
use serde::{Deserialize, Serialize};
use std::{collections::{BTreeMap, BTreeSet}, time::Duration};

const MOUNTED_UI: u32 = 181;
const INSTANCE_PREFIX: &str = "__mounted.";

pub(crate) fn mounted_ui_key(id: u64) -> String { format!("{INSTANCE_PREFIX}{id}") }
pub(crate) fn mounted_ui_id(key: &str) -> Option<u64> { key.strip_prefix(INSTANCE_PREFIX)?.parse().ok() }

fn instance_key(id: u64) -> String { mounted_ui_key(id) }
fn instance_id(key: &str) -> Option<u64> { mounted_ui_id(key) }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum UiKind { Mount, Unmount, PrinterHide }

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
enum PendingUi {
    Mount { component: std::sync::Arc<String>, arguments: Vec<Value>, lifetime: Option<Duration> },
    Unmount { name: String, duration: Duration },
    HidePrinter { duration: Option<Duration>, clear: bool },
}
impl PendingUi {
    fn kind(&self) -> UiKind {
        match self { Self::Mount { .. } => UiKind::Mount, Self::Unmount { .. } => UiKind::Unmount, Self::HidePrinter { .. } => UiKind::PrinterHide }
    }
}

#[derive(Default, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct UiOverlayState {
    next: u64,
    pending: BTreeMap<u64, PendingUi>,
    live: BTreeSet<u64>,
    invalid_through: u64,
}
impl UiOverlayState {
    pub(crate) fn discard_builders(&mut self) { self.pending.clear(); }
    pub(crate) fn has_pending_builders(&self) -> bool { !self.pending.is_empty() }

    pub(crate) fn referenced_operations(&self) -> impl Iterator<Item = u64> + '_ {
        self.live.iter().copied().chain(
            self.pending.values().filter_map(|pending| match pending {
                PendingUi::Unmount { name, .. } => instance_id(name),
                _ => None,
            }),
        )
    }

    pub(crate) fn pending_value_roots(&self) -> impl Iterator<Item = &Value> + '_ {
        self.pending.values().flat_map(|pending| match pending {
            PendingUi::Mount { arguments, .. } => arguments.as_slice(),
            _ => &[],
        })
    }

    pub(crate) fn valid_ownership(&self, kinds: &[(u64, u32)], high_water: u64) -> bool {
        self.invalid_through <= high_water && self.live.iter().all(|id|
            *id > self.invalid_through && super::recorded_operation_kind(kinds, *id) == Some(MOUNTED_UI))
    }

    fn insert(&mut self, pending: PendingUi) -> Result<u64, NativeError> {
        let id = self.next.checked_add(1).ok_or_else(|| NativeError::message("UI builder identities exhausted"))?;
        self.next = id;
        self.pending.insert(id, pending);
        Ok(id)
    }
    fn pending(&mut self, id: u64, kind: UiKind) -> Result<&mut PendingUi, NativeError> {
        self.pending.get_mut(&id).filter(|pending| pending.kind() == kind)
            .ok_or_else(|| NativeError::message("invalid or already committed UI builder"))
    }
}

fn duration(value: ScriptDuration) -> Result<Duration, NativeError> {
    u64::try_from(value.as_nanos()).map(Duration::from_nanos)
        .map_err(|_| NativeError::message("UI time must be non-negative"))
}
fn set_time(context: &mut StoryHostContext, id: u64, kind: UiKind, value: ScriptDuration) -> Result<(), NativeError> {
    let value = duration(value)?;
    match context.ui_overlay.pending(id, kind)? {
        PendingUi::Mount { lifetime, .. } => *lifetime = Some(value),
        PendingUi::Unmount { duration, .. } => *duration = value,
        PendingUi::HidePrinter { duration, .. } => *duration = Some(value),
    }
    Ok(())
}
fn commit(context: &mut StoryHostContext, id: u64, kind: UiKind, operation_type: u32) -> Result<u64, NativeError> {
    context.ui_overlay.pending(id, kind)?;
    let pending = context.ui_overlay.pending.remove(&id).expect("validated UI builder");
    if matches!(pending, PendingUi::HidePrinter { clear: true, .. }) {
        context.dialogue.speaker = None;
        context.dialogue.buffer = None;
        context.dialogue.keep_on_advance = false;
    }
    let operation = context.submit_operation_with(|operation| [match pending {
        PendingUi::Mount { component, arguments, lifetime } => StoryEffect::MountUiOverlay {
            name: instance_key(operation), component, arguments, lifetime,
        },
        PendingUi::Unmount { name, duration, .. } => StoryEffect::UnmountUiOverlay { name, duration },
        PendingUi::HidePrinter { duration, clear } => StoryEffect::HidePrinter { duration, clear },
    }], Value::Unit)?;
    context.register_operation_kind(operation, operation_type)?;
    if kind == UiKind::Mount { context.ui_overlay.live.insert(operation); }
    Ok(operation)
}

#[derive(Clone, Copy, hiraku_script::HksHandle)]
#[hks(name = "UiMountBuilder", handle_type = 180)]
struct UiMountBuilder(u64);
#[derive(Clone, Copy, hiraku_script::HksHandle)]
#[hks(name = "MountedUi", handle_type = 181)]
struct MountedUi(u64);

#[hiraku_script::hks_module(effect = effect)]
mod mount {
    use crate::script::capabilities::ui_overlay::{Duration, MOUNTED_UI, MountedUi, NativeError, PendingUi, ScriptDuration, StoryHostContext, UiKind, UiMountBuilder, UiUnmountBuilder, commit, instance_key, set_time, validate_mounted};
    #[hks(name = "time", selector = "UiMountBuilder", receiver, label = "Duration", fluent(group = "Timing", order = 20))]
    fn time(context: &mut StoryHostContext, builder: UiMountBuilder, #[hks(label = "Duration")] value: ScriptDuration) -> Result<UiMountBuilder, NativeError> {
        set_time(context, builder.0, UiKind::Mount, value)?;
        Ok(builder)
    }
    #[hks(name = "commit", selector = "UiMountBuilder", receiver, statement_commit)]
    fn commit_builder(context: &mut StoryHostContext, builder: UiMountBuilder) -> Result<MountedUi, NativeError> {
        commit(context, builder.0, UiKind::Mount, MOUNTED_UI).map(MountedUi)
    }
    #[hks(name = "await", selector = "UiMountBuilder", receiver, effect = control)]
    fn await_builder(context: &mut StoryHostContext, builder: UiMountBuilder) -> Result<(), NativeError> {
        let mounted = commit_builder(context, builder)?;
        context.await_operation(mounted.0)
    }
    #[hks(name = "await", selector = "MountedUi", receiver, effect = control)]
    pub(crate) fn await_mount(context: &mut StoryHostContext, mounted: MountedUi) -> Result<(), NativeError> {
        validate_mounted(context, mounted.0)?;
        context.await_operation(mounted.0)
    }
    #[hks(name = "unmount", selector = "MountedUi", receiver, label = "Unmount", fluent(group = "Overlay", order = 10))]
    pub(crate) fn unmount(context: &mut StoryHostContext, mounted: MountedUi) -> Result<UiUnmountBuilder, NativeError> {
        validate_mounted(context, mounted.0)?;
        context.ui_overlay.insert(PendingUi::Unmount {
            name: instance_key(mounted.0), duration: Duration::ZERO,
        }).map(UiUnmountBuilder)
    }
    #[hks(name = "exists", selector = "MountedUi", receiver, effect = query, label = "Exists", fluent(group = "Query", order = 20))]
    pub(crate) fn exists(context: &mut StoryHostContext, mounted: MountedUi) -> Result<bool, NativeError> {
        if mounted.0 <= context.ui_overlay.invalid_through { return Ok(false); }
        context.validate_operation_kind(mounted.0, MOUNTED_UI)?;
        Ok(context.ui_overlay.live.contains(&mounted.0))
    }
}

fn validate_mounted(context: &StoryHostContext, id: u64) -> Result<(), NativeError> {
    context.validate_operation_kind(id, MOUNTED_UI)?;
    if id <= context.ui_overlay.invalid_through {
        return Err(NativeError::message("MountedUi belongs to a reset presentation"));
    }
    Ok(())
}

macro_rules! operation_api {
    ($module:ident, $builder:ident, $builder_name:literal, $builder_tag:literal,
     $operation:ident, $operation_name:literal, $operation_tag:literal, $kind:ident) => {
        #[derive(Clone, Copy, hiraku_script::HksHandle)]
        #[hks(name = $builder_name, handle_type = $builder_tag)]
        struct $builder(u64);
        #[derive(Clone, Copy, hiraku_script::HksHandle)]
        #[hks(name = $operation_name, handle_type = $operation_tag)]
        struct $operation(u64);
        #[hiraku_script::hks_module(effect = effect)]
        mod $module {
            use crate::script::capabilities::ui_overlay::{$builder, $operation, UiKind, commit, set_time};
            use crate::script::capabilities::StoryHostContext;
            use hiraku_script::{ScriptDuration, native::NativeError};
            #[hks(name = "time", selector = $builder_name, receiver, label = "Duration", fluent(group = "Timing", order = 20))]
            fn time(context: &mut StoryHostContext, builder: $builder, #[hks(label = "Duration")] value: ScriptDuration) -> Result<$builder, NativeError> {
                set_time(context, builder.0, UiKind::$kind, value)?;
                Ok(builder)
            }
            #[hks(name = "commit", selector = $builder_name, receiver, statement_commit)]
            fn commit_builder(context: &mut StoryHostContext, builder: $builder) -> Result<$operation, NativeError> {
                commit(context, builder.0, UiKind::$kind, $operation_tag).map($operation)
            }
            #[hks(name = "await", selector = $builder_name, receiver, effect = control)]
            fn await_builder(context: &mut StoryHostContext, builder: $builder) -> Result<(), NativeError> {
                let operation = commit_builder(context, builder)?;
                context.await_operation(operation.0)
            }
            #[hks(name = "await", selector = $operation_name, receiver, effect = control)]
            fn await_operation(context: &mut StoryHostContext, operation: $operation) -> Result<(), NativeError> {
                context.validate_operation_kind(operation.0, $operation_tag)?;
                context.await_operation(operation.0)
            }
            #[hks(name = "cancel", selector = $operation_name, receiver, effect = control)]
            fn cancel(context: &mut StoryHostContext, operation: $operation) -> Result<(), NativeError> {
                context.validate_operation_kind(operation.0, $operation_tag)?;
                context.cancel_operation(operation.0)
            }
        }
    };
}
operation_api!(unmount, UiUnmountBuilder, "UiUnmountBuilder", 182, UiUnmountOperation, "UiUnmountOperation", 183, Unmount);
operation_api!(printer, PrinterHideBuilder, "PrinterHideBuilder", 184, PrinterHideOperation, "PrinterHideOperation", 185, PrinterHide);

#[hiraku_script::hks_module("ui", effect = effect)]
mod ui_api {
    use crate::script::capabilities::ui_overlay::{BuiltinCall, NativeError, PendingUi, StoryHostContext, UiMountBuilder, Value};
    use hiraku_script::native::IntoHksValue;
    #[hks(name = "mount", raw)]
    fn mount(context: &mut StoryHostContext, call: &BuiltinCall) -> Result<Value, NativeError> {
        let [component_arg, props_arg] = call.arguments.as_slice() else {
            return Err(NativeError::message("ui.mount requires a component function and props"));
        };
        if !matches!(component_arg.value, Value::Function { .. }) {
            return Err(NativeError::TypeMismatch("UI component function reference"));
        }
        let component = context.ui_component(&component_arg.value)?;
        context
            .ui_overlay
            .insert(PendingUi::Mount {
                component,
                arguments: vec![props_arg.value.clone()],
                lifetime: None,
            })
            .map(|id| UiMountBuilder(id).into_hks_value())
    }

    #[hks(name = "mountRole", raw)]
    fn mount_role(context: &mut StoryHostContext, call: &BuiltinCall) -> Result<Value, NativeError> {
        let [role_arg] = call.arguments.as_slice() else {
            return Err(NativeError::message("ui.mountRole requires a Role"));
        };
        let role = context
            .role_codec
            .ok_or(NativeError::TypeMismatch("Role"))?
            .decode(&role_arg.value)?;
        let component = context
            .scopes
            .role(role)
            .cloned()
            .ok_or_else(|| {
                NativeError::message(format!("UI role `{}` has no binding", role.as_key()))
            })?;
        context
            .ui_overlay
            .insert(PendingUi::Mount {
                component,
                arguments: Vec::new(),
                lifetime: None,
            })
            .map(|id| UiMountBuilder(id).into_hks_value())
    }
}
#[hiraku_script::hks_module("printer", effect = effect)]
mod printer_api {
    use crate::script::capabilities::ui_overlay::{NativeError, PendingUi, PrinterHideBuilder, StoryHostContext, UiKind};
    #[hks(name = "hide")]
    fn hide(context: &mut StoryHostContext) -> Result<PrinterHideBuilder, NativeError> {
        context.ui_overlay.insert(PendingUi::HidePrinter { duration: None, clear: true }).map(PrinterHideBuilder)
    }
    #[hks(name = "keep", selector = "PrinterHideBuilder", receiver, label = "Keep Text", fluent(group = "Options", order = 10))]
    fn keep(context: &mut StoryHostContext, builder: PrinterHideBuilder) -> Result<PrinterHideBuilder, NativeError> {
        if let PendingUi::HidePrinter { clear, .. } = context.ui_overlay.pending(builder.0, UiKind::PrinterHide)? {
            *clear = false;
        }
        Ok(builder)
    }
}

impl StoryNativeHost {
    pub(crate) fn mounted_ui_exists(&self, key: &str) -> bool {
        instance_id(key).is_some_and(|id| self.context.ui_overlay.live.contains(&id))
    }

    pub(crate) fn finish_ui_effect(&mut self, effect: &StoryEffect, cancelled: bool) {
        let key = match effect {
            StoryEffect::MountUiOverlay { name, lifetime, .. } if cancelled || lifetime.is_some() => name,
            StoryEffect::UnmountUiOverlay { name, .. } => name,
            _ => return,
        };
        if let Some(id) = instance_id(key) { self.context.ui_overlay.live.remove(&id); }
    }

    pub(crate) fn cancel_mounted_operation(&mut self, operation: u64) {
        self.context.ui_overlay.live.remove(&operation);
    }

    pub(crate) fn preserve_operation_counter(&mut self, previous: &Self) {
        self.context.next_operation = self.context.next_operation.max(previous.context.next_operation);
    }

    pub(crate) fn reset_mounted_ui(&mut self) {
        self.context.ui_overlay.live.clear();
        self.context.ui_overlay.discard_builders();
        self.context.ui_overlay.invalid_through = self.context.next_operation;
    }
}

impl StoryNativeHostSnapshot {
    pub(crate) fn mounted_ui_operations(&self) -> impl Iterator<Item = u64> + '_ {
        self.ui_overlay.live.iter().copied()
    }
}

pub(crate) fn register(registry: &mut NativeRegistry<StoryHostContext>, ui_node: ScriptType) {
    ui_api::register_hks(registry).expect("overlay factory registers once");
    printer_api::register_hks(registry).expect("printer hide factory registers once");
    mount::register_hks(registry).expect("mounted UI registers once");
    unmount::register_hks(registry).expect("unmount operation registers once");
    printer::register_hks(registry).expect("printer hide operation registers once");
    let result = UiMountBuilder::hks_script_type(registry);
    let mount_id = hiraku_script::native::stable_builtin_id("ui.mount");
    let mount_role_id = hiraku_script::native::stable_builtin_id("ui.mountRole");
    let props_sym = registry.define_type("__ui_mount_P");
    let props = ScriptType::TypeParameter(props_sym);
    // Single signature: ui.mount<P: Serialize + Deserialize>(component: (P) -> UiNode, props: P) -> UiMountBuilder
    registry
        .set_signature(
            mount_id,
            hiraku_script::FunctionSignature {
                receiver: None,
                parameters: vec![
                    ScriptType::Callable {
                        contexts: Vec::new(),
                        receiver: None,
                        parameters: vec![props.clone()],
                        result: Box::new(ui_node.clone()),
                    },
                    props,
                ],
                variadic: None,
                result: result.clone(),
                auto_bounds: vec![
                    (props_sym, "Serialize".into()),
                    (props_sym, "Deserialize".into()),
                ],
            },
        )
        .expect("ui.mount signature");
    // Single signature: ui.mountRole(role: Role<() -> UiNode>) -> UiMountBuilder
    let role_no_args = super::ui_roles::role_script_type(
        registry,
        ScriptType::Callable {
            contexts: Vec::new(),
            receiver: None,
            parameters: Vec::new(),
            result: Box::new(ui_node),
        },
    );
    registry
        .set_signature(
            mount_role_id,
            hiraku_script::FunctionSignature {
                receiver: None,
                parameters: vec![role_no_args],
                variadic: None,
                result,
                auto_bounds: Vec::new(),
            },
        )
        .expect("ui.mountRole signature");
    registry
        .set_authoring_metadata(
            mount_id,
            hiraku_script::NativeAuthoringMeta::new()
                .with_display_label("Mount UI Overlay")
                .with_category("ui")
                .with_parameters(vec![
                    hiraku_script::NativeParamAuthoringMeta::from_rust_ident("component")
                        .with_display_label("Component"),
                    hiraku_script::NativeParamAuthoringMeta::from_rust_ident("props")
                        .with_display_label("Props"),
                ]),
        )
        .expect("ui.mount authoring metadata");
    registry
        .set_authoring_metadata(
            mount_role_id,
            hiraku_script::NativeAuthoringMeta::new()
                .with_display_label("Mount UI Role Overlay")
                .with_category("ui")
                .with_parameters(vec![
                    hiraku_script::NativeParamAuthoringMeta::from_rust_ident("role")
                        .with_display_label("Role"),
                ]),
        )
        .expect("ui.mountRole authoring metadata");
    registry.removed_function("ui.mountFor", "use ui.mount(component, props).time(duration)")
        .expect("removed mountFor diagnostic registers once");
    for (name, hint) in [
        ("printer.hide", "remove positional time; use printer.hide().time(duration)"),
        ("UiMountBuilder.time", "mount lifetime requires Duration; use .time(1s)"),
        ("UiUnmountBuilder.time", "unmount fade requires Duration; use .time(200ms)"),
        ("PrinterHideBuilder.time", "printer fade requires Duration; use .time(200ms)"),
    ] {
        registry.set_migration_hint(hiraku_script::native::stable_builtin_id(name), hint)
            .expect("UI timing hint targets its typed registration");
    }
}

#[cfg(test)]
mod tests {
    use crate::script::capabilities::NativeSubmission;
    use super::*;

    fn arguments() -> Vec<Value> {
        vec![Value::Map(hiraku_script::IndexMap::from([("name".into(), Value::String("Alice".into()))]))]
    }
    fn mount_builder(context: &mut StoryHostContext) -> u64 {
        context.ui_overlay.insert(PendingUi::Mount {
            component: std::sync::Arc::new("ui/notice.hks".into()), arguments: arguments(), lifetime: None,
        }).unwrap()
    }

    #[test]
    fn overlay_builders_do_not_publish_before_commit_and_commit_once() {
        let mut context = StoryHostContext::default();
        let builder = mount_builder(&mut context);
        set_time(&mut context, builder, UiKind::Mount, ScriptDuration::from_nanos(1)).unwrap();
        assert!(context.commands.is_empty());
        assert!(set_time(&mut context, builder, UiKind::Mount, ScriptDuration::from_nanos(-1)).is_err());
        let operation = commit(&mut context, builder, UiKind::Mount, MOUNTED_UI).unwrap();
        assert_eq!(context.commands.len(), 1);
        assert!(matches!(&context.commands[0], NativeSubmission::Operation(submission)
            if matches!(submission.effects.as_slice(), [StoryEffect::MountUiOverlay {
                lifetime: Some(duration), arguments: actual, name, ..
            }] if *duration == Duration::from_nanos(1) && actual == &arguments() && name == &instance_key(operation))));
        assert!(commit(&mut context, builder, UiKind::Mount, MOUNTED_UI).is_err());
        assert_eq!(context.commands.len(), 1);
        assert!(context.validate_operation_kind(operation, MOUNTED_UI).is_ok());
        assert!(context.validate_operation_kind(operation, 183).is_err());
    }

    #[test]
    fn persistent_mount_and_explicit_zero_lifetime_are_distinct() {
        let mut context = StoryHostContext::default();
        let persistent = mount_builder(&mut context);
        commit(&mut context, persistent, UiKind::Mount, MOUNTED_UI).unwrap();
        let timed = mount_builder(&mut context);
        set_time(&mut context, timed, UiKind::Mount, ScriptDuration::ZERO).unwrap();
        commit(&mut context, timed, UiKind::Mount, MOUNTED_UI).unwrap();
        assert!(matches!(&context.commands[0], NativeSubmission::Operation(submission)
            if matches!(submission.effects.as_slice(), [StoryEffect::MountUiOverlay { lifetime: None, .. }])));
        assert!(matches!(&context.commands[1], NativeSubmission::Operation(submission)
            if matches!(submission.effects.as_slice(), [StoryEffect::MountUiOverlay { lifetime: Some(duration), .. }] if duration.is_zero())));
    }

    #[test]
    fn unmount_keeps_exact_duration_and_rejects_wrong_builder_kind() {
        let mut context = StoryHostContext::default();
        let builder = context.ui_overlay.insert(PendingUi::Unmount {
            name: instance_key(1), duration: Duration::ZERO,
        }).unwrap();
        assert!(set_time(&mut context, builder, UiKind::PrinterHide, ScriptDuration::ZERO).is_err());
        set_time(&mut context, builder, UiKind::Unmount, ScriptDuration::from_nanos(1)).unwrap();
        commit(&mut context, builder, UiKind::Unmount, 183).unwrap();
        assert!(matches!(&context.commands[0], NativeSubmission::Operation(submission)
            if matches!(submission.effects.as_slice(), [StoryEffect::UnmountUiOverlay { duration, .. }]
                if *duration == Duration::from_nanos(1))));
    }

    #[test]
    fn equal_mounts_have_independent_reservations_and_removed_handles_never_retarget() {
        let mut host = StoryNativeHost::default();
        let first = mount_builder(&mut host.context);
        let first = commit(&mut host.context, first, UiKind::Mount, MOUNTED_UI).unwrap();
        let second = mount_builder(&mut host.context);
        let second = commit(&mut host.context, second, UiKind::Mount, MOUNTED_UI).unwrap();
        assert_ne!(first, second);
        assert!(host.mounted_ui_exists(&instance_key(first)));
        assert!(host.mounted_ui_exists(&instance_key(second)));
        let mounted = StoryEffect::MountUiOverlay {
            name: instance_key(first), component: std::sync::Arc::new("ui/notice.hks".into()), arguments: arguments(), lifetime: None,
        };
        host.finish_ui_effect(&mounted, false);
        assert!(host.mounted_ui_exists(&instance_key(first)), "initial readiness does not remove persistent ownership");
        let teardown = StoryEffect::UnmountUiOverlay { name: instance_key(first), duration: Duration::from_nanos(1) };
        host.finish_ui_effect(&teardown, false);
        assert!(!host.mounted_ui_exists(&instance_key(first)));
        assert!(host.mounted_ui_exists(&instance_key(second)));
        let stale = mount::unmount(&mut host.context, MountedUi(first)).unwrap();
        let stale = commit(&mut host.context, stale.0, UiKind::Unmount, 183).unwrap();
        let NativeSubmission::Operation(submission) = host.context.commands.last().unwrap() else { panic!("unmount submission") };
        assert_eq!(submission.id, stale);
        assert!(matches!(&submission.effects[0], StoryEffect::UnmountUiOverlay { name, .. } if name == &instance_key(first)));
        assert!(host.mounted_ui_exists(&instance_key(second)));
    }

    #[test]
    fn ownership_survives_snapshot_and_late_teardown_but_not_reset() {
        let mut host = StoryNativeHost::default();
        let builder = mount_builder(&mut host.context);
        let first = commit(&mut host.context, builder, UiKind::Mount, MOUNTED_UI).unwrap();
        let bytes = hiraku_script::hson::to_vec(&host.snapshot()).unwrap();
        let mut host = StoryNativeHost::restore(hiraku_script::hson::from_slice(&bytes).unwrap());
        assert!(host.mounted_ui_exists(&instance_key(first)));
        host.reset_mounted_ui();
        assert!(!mount::exists(&mut host.context, MountedUi(first)).unwrap());
        assert!(mount::unmount(&mut host.context, MountedUi(first)).is_err());
        let builder = mount_builder(&mut host.context);
        let second = commit(&mut host.context, builder, UiKind::Mount, MOUNTED_UI).unwrap();
        assert!(second > first);
        host.finish_ui_effect(&StoryEffect::UnmountUiOverlay { name: instance_key(first), duration: Duration::ZERO }, true);
        assert!(host.mounted_ui_exists(&instance_key(second)));
        host.finish_ui_effect(&StoryEffect::MountUiOverlay {
            name: instance_key(second), component: std::sync::Arc::new("ui/notice.hks".into()), arguments: arguments(), lifetime: None,
        }, true);
        assert!(!host.mounted_ui_exists(&instance_key(second)));
        let mut reset = StoryNativeHost::default();
        reset.preserve_operation_counter(&host);
        reset.reset_mounted_ui();
        assert!(reset.context.operation_kinds.is_empty(), "reset releases dead type history");
        assert!(!mount::exists(&mut reset.context, MountedUi(second)).unwrap());
        assert!(mount::unmount(&mut reset.context, MountedUi(second)).is_err());
        assert!(mount::await_mount(&mut reset.context, MountedUi(second)).is_err());
        assert!(reset.context.operation_action.is_none());
        assert!(reset.context.ui_overlay.pending.is_empty());
        let builder = mount_builder(&mut reset.context);
        let third = commit(&mut reset.context, builder, UiKind::Mount, MOUNTED_UI).unwrap();
        assert!(third > second);
        assert!(reset.snapshot().valid_operation_metadata());
        let mut rewound = StoryNativeHost::restore(hiraku_script::hson::from_slice(&bytes).unwrap());
        rewound.preserve_operation_counter(&reset);
        let builder = mount_builder(&mut rewound.context);
        let fourth = commit(&mut rewound.context, builder, UiKind::Mount, MOUNTED_UI).unwrap();
        assert!(fourth > third, "loading an earlier snapshot cannot recycle future IDs");
        assert!(rewound.snapshot().valid_operation_metadata());
    }
}
