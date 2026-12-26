use crate::script::navigation::NavigationRequest;
use super::{StoryHostContext, StoryNativeHost};
use hiraku_script::{ScriptDuration, Value};
use hiraku_script::native::{NativeError, NativeRegistry};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, time::Duration};

#[derive(Clone, Copy, hiraku_script::HksHandle)]
#[hks(name = "Countdown", handle_type = 57)]
struct Countdown(u64);
#[derive(Clone, Copy, hiraku_script::HksHandle)]
#[hks(name = "CountdownBuilder", handle_type = 55)]
struct CountdownBuilder(u64);
#[derive(Clone, Copy, hiraku_script::HksHandle)]
#[hks(name = "CountdownResetBuilder", handle_type = 56)]
struct CountdownResetBuilder(u64);
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct TimerState {
    remaining: Duration,
    elapsed: Duration,
    running: bool,
    navigation: Option<NavigationRequest>,
    name: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
enum PendingTimer {
    Create { duration: Duration, running: bool, navigation: Option<NavigationRequest>, name: Option<String> },
    Reset { timer: u64, duration: Duration },
}
#[derive(Default, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct ClockState {
    next: u64,
    timers: BTreeMap<u64, TimerState>,
    pending: BTreeMap<u64, PendingTimer>,
}
impl ClockState {
    pub(crate) fn discard_builders(&mut self) { self.pending.clear(); }
    pub(crate) fn has_pending_builders(&self) -> bool { !self.pending.is_empty() }
    pub(crate) fn advance(&mut self, delta: Duration) -> bool {
        let mut active = false;
        for timer in self.timers.values_mut().filter(|timer| timer.running) {
            let elapsed = delta.min(timer.remaining);
            active |= !elapsed.is_zero();
            timer.remaining -= elapsed;
            timer.elapsed += elapsed;
        }
        active
    }
    fn get_mut(&mut self, timer: Countdown) -> Result<&mut TimerState, NativeError> {
        self.timers.get_mut(&timer.0).ok_or_else(|| NativeError::message("countdown has been disposed or does not belong to this story session"))
    }
    fn insert(&mut self, pending: PendingTimer) -> Result<u64, NativeError> {
        let id = self.next.checked_add(1).ok_or_else(|| NativeError::message("countdown handles exhausted"))?;
        self.next = id;
        self.pending.insert(id, pending);
        Ok(id)
    }
    fn create(&mut self, id: u64) -> Result<&mut PendingTimer, NativeError> {
        match self.pending.get_mut(&id) {
            Some(pending @ PendingTimer::Create { .. }) => Ok(pending),
            _ => Err(NativeError::message("invalid or committed countdown builder")),
        }
    }
    fn validate_name(&self, id: u64, name: &str) -> Result<(), NativeError> {
        if name.trim().is_empty() { return Err(NativeError::message("countdown name must not be empty")); }
        if self.timers.iter().any(|(&other, timer)| other != id && timer.name.as_deref() == Some(name)) {
            return Err(NativeError::message(format!("countdown `{name}` already exists")));
        }
        Ok(())
    }
}
fn script_duration(value: Duration) -> Result<ScriptDuration, NativeError> {
    i64::try_from(value.as_nanos()).map(ScriptDuration::from_nanos)
        .map_err(|_| NativeError::message("countdown observation exceeds Duration range"))
}
pub(crate) fn register(registry: &mut NativeRegistry<StoryHostContext>) {
    factory::register_hks(registry).expect("clock factory registration must be consistent");
    methods::register_hks(registry).expect("clock methods registration must be consistent");
    for (selector_type, ty_name) in [
        ("CountdownBuilder", "CountdownBuilder"),
        ("Countdown", "Countdown"),
    ] {
        let sym = registry.define_type(ty_name);
        let id = hiraku_script::native::stable_builtin_id(&format!("{selector_type}.onExpire"));
        registry
            .set_signature(
                id,
                hiraku_script::FunctionSignature {
                    receiver: Some(hiraku_script::ScriptType::Named(sym)),
                    parameters: vec![hiraku_script::ScriptType::Module],
                    variadic: None,
                    result: hiraku_script::ScriptType::Named(sym),
                    auto_bounds: Vec::new(),
                },
            )
            .expect("onExpire Module signature");
        let expire_param = || {
            vec![
                hiraku_script::NativeParamAuthoringMeta::from_rust_ident("target")
                    .with_display_label("Target")
                    .with_asset_kind("script"),
            ]
        };
        let order = if selector_type == "CountdownBuilder" { 14 } else { 12 };
        registry
            .set_authoring_metadata(
                id,
                hiraku_script::NativeAuthoringMeta::new()
                    .with_display_label("On Expire")
                    .with_fluent(hiraku_script::NativeFluentMeta {
                        group: Some("Navigation".into()),
                        repeatable: false,
                        order: Some(order),
                    })
                    .with_parameters(expire_param()),
            )
            .expect("onExpire authoring metadata");
        registry
            .add_overload_with_params(
                id,
                hiraku_script::FunctionSignature {
                    receiver: Some(hiraku_script::ScriptType::Named(sym)),
                    parameters: vec![hiraku_script::ScriptType::String],
                    variadic: None,
                    result: hiraku_script::ScriptType::Named(sym),
                    auto_bounds: Vec::new(),
                },
                expire_param(),
            )
            .expect("onExpire String overload");
    }
    #[cfg(test)]
    registry.register_fn("test.remaining", hiraku_script::NativeEffect::Query, methods::remaining)
        .expect("test query registers before the native schema is frozen");
    registry.removed_selector("Countdown", "gotoOnExpire", "use timer.onExpire(path)").expect("clock migration metadata");
    registry.removed_selector("CountdownBuilder", "gotoOnExpire", "use .onExpire(path)").expect("clock builder migration metadata");
    for (name, help) in [
        ("clock.countdown", "use clock.countdown().time(duration).onExpire(path)"),
        ("Countdown.reset", "use timer.reset().time(duration)"),
        ("CountdownBuilder.time", "time requires Duration; use .time(5s)"),
        ("CountdownResetBuilder.time", "time requires Duration; use .time(5s)"),
    ] {
        registry.set_migration_hint(hiraku_script::native::stable_builtin_id(name), help).expect("clock migration hint");
    }
}
#[hiraku_script::hks_module("clock", effect = effect)]
mod factory {
    use crate::script::capabilities::clock::{CountdownBuilder, Duration, NativeError, PendingTimer, StoryHostContext};
    #[hks]
    pub(crate) fn countdown(context: &mut StoryHostContext) -> Result<CountdownBuilder, NativeError> {
        context.clock.insert(PendingTimer::Create { duration: Duration::ZERO, running: true, navigation: None, name: None }).map(CountdownBuilder)
    }
}
#[hiraku_script::hks_module(effect = effect)]
mod methods {
    use crate::script::capabilities::clock::{Countdown, CountdownBuilder, CountdownResetBuilder, Duration, NativeError, NavigationRequest, PendingTimer, ScriptDuration, StoryHostContext, TimerState, script_duration};
    #[hks(name = "time", selector = "CountdownBuilder", receiver, label = "Duration", fluent(group = "Timing", order = 10))]
    pub(crate) fn time(context: &mut StoryHostContext, builder: CountdownBuilder, #[hks(label = "Duration")] value: ScriptDuration) -> Result<CountdownBuilder, NativeError> {
        let value = crate::script::capabilities::duration(value)?;
        let PendingTimer::Create { duration, .. } = context.clock.create(builder.0)? else { unreachable!() };
        *duration = value; Ok(builder)
    }
    #[hks(name = "pause", selector = "CountdownBuilder", receiver, label = "Start Paused", fluent(group = "State", order = 20))]
    pub(crate) fn builder_pause(context: &mut StoryHostContext, builder: CountdownBuilder) -> Result<CountdownBuilder, NativeError> {
        let PendingTimer::Create { running, .. } = context.clock.create(builder.0)? else { unreachable!() };
        *running = false; Ok(builder)
    }
    #[hks(name = "resume", selector = "CountdownBuilder", receiver, label = "Start Running", fluent(group = "State", order = 21))]
    pub(crate) fn builder_resume(context: &mut StoryHostContext, builder: CountdownBuilder) -> Result<CountdownBuilder, NativeError> {
        let PendingTimer::Create { running, .. } = context.clock.create(builder.0)? else { unreachable!() };
        *running = true; Ok(builder)
    }
    #[hks(name = "named", selector = "CountdownBuilder", receiver, label = "Name", fluent(group = "Timer", order = 12))]
    fn builder_named(context: &mut StoryHostContext, builder: CountdownBuilder, #[hks(label = "Name")] name: String) -> Result<CountdownBuilder, NativeError> {
        context.clock.validate_name(builder.0, &name)?;
        let PendingTimer::Create { name: target, .. } = context.clock.create(builder.0)? else { unreachable!() };
        *target = Some(name); Ok(builder)
    }
    #[hks(name = "onExpire", selector = "CountdownBuilder", receiver, raw)]
    fn on_expire(context: &mut StoryHostContext, call: &hiraku_script::BuiltinCall) -> Result<hiraku_script::Value, NativeError> {
        let Some(recv) = call.receiver.as_ref() else {
            return Err(NativeError::message("onExpire requires a CountdownBuilder receiver"));
        };
        let [target] = call.arguments.as_slice() else {
            return Err(NativeError::message("onExpire expects a Module or script path"));
        };
        let builder = <CountdownBuilder as hiraku_script::native::FromHksValue>::from_hks_value(recv)?;
        let path = match &target.value {
            hiraku_script::Value::Module(module) => crate::script::navigation::module_name_to_path(module),
            hiraku_script::Value::String(path) => path.clone(),
            _ => return Err(NativeError::TypeMismatch("Module")),
        };
        let mut request = NavigationRequest::goto(path)?.with_origin(context.origin.clone());
        request.preload = Some(false);
        let PendingTimer::Create { navigation, .. } = context.clock.create(builder.0)? else { unreachable!() };
        *navigation = Some(request);
        Ok(hiraku_script::native::IntoHksValue::into_hks_value(builder))
    }
    #[hks(name = "commit", selector = "CountdownBuilder", receiver, statement_commit)]
    pub(crate) fn commit(context: &mut StoryHostContext, builder: CountdownBuilder) -> Result<Countdown, NativeError> {
        context.clock.create(builder.0)?;
        if let Some(PendingTimer::Create { name: Some(name), .. }) = context.clock.pending.get(&builder.0) {
            context.clock.validate_name(builder.0, name)?;
        }
        let Some(PendingTimer::Create { duration, running, navigation, name }) = context.clock.pending.remove(&builder.0) else { unreachable!() };
        context.clock.timers.insert(builder.0, TimerState { remaining: duration, elapsed: Duration::ZERO, running, navigation, name });
        Ok(Countdown(builder.0))
    }
    #[hks(selector = "Countdown", receiver, label = "Name", fluent(group = "Timer", order = 10))]
    pub(crate) fn named(context: &mut StoryHostContext, timer: Countdown, #[hks(label = "Name")] name: String) -> Result<Countdown, NativeError> {
        context.clock.validate_name(timer.0, &name)?;
        context.clock.get_mut(timer)?.name = Some(name); Ok(timer)
    }
    pub(crate) fn set_identity_on_expire(context: &mut StoryHostContext, timer: Countdown, path: String) -> Result<Countdown, NativeError> {
        let mut request = NavigationRequest::goto(path)?.with_origin(context.origin.clone());
        request.preload = Some(false);
        context.clock.get_mut(timer)?.navigation = Some(request);
        Ok(timer)
    }
    #[hks(name = "onExpire", selector = "Countdown", receiver, raw)]
    pub(crate) fn identity_on_expire(context: &mut StoryHostContext, call: &hiraku_script::BuiltinCall) -> Result<hiraku_script::Value, NativeError> {
        let Some(recv) = call.receiver.as_ref() else {
            return Err(NativeError::message("onExpire requires a Countdown receiver"));
        };
        let [target] = call.arguments.as_slice() else {
            return Err(NativeError::message("onExpire expects a Module or script path"));
        };
        let timer = <Countdown as hiraku_script::native::FromHksValue>::from_hks_value(recv)?;
        let path = match &target.value {
            hiraku_script::Value::Module(module) => crate::script::navigation::module_name_to_path(module),
            hiraku_script::Value::String(path) => path.clone(),
            _ => return Err(NativeError::TypeMismatch("Module")),
        };
        let timer = set_identity_on_expire(context, timer, path)?;
        Ok(hiraku_script::native::IntoHksValue::into_hks_value(timer))
    }
    #[hks(selector = "Countdown", receiver, effect = query, label = "Remaining", fluent(group = "Query", order = 50))]
    pub(crate) fn remaining(context: &mut StoryHostContext, timer: Countdown) -> Result<ScriptDuration, NativeError> {
        script_duration(context.clock.get_mut(timer)?.remaining)
    }
    #[hks(selector = "Countdown", receiver, effect = query, label = "Elapsed", fluent(group = "Query", order = 52))]
    pub(crate) fn elapsed(context: &mut StoryHostContext, timer: Countdown) -> Result<ScriptDuration, NativeError> {
        script_duration(context.clock.get_mut(timer)?.elapsed)
    }
    #[hks(selector = "Countdown", receiver, label = "Pause", fluent(group = "State", order = 20))]
    pub(crate) fn pause(context: &mut StoryHostContext, timer: Countdown) -> Result<Countdown, NativeError> {
        context.clock.get_mut(timer)?.running = false; Ok(timer)
    }
    #[hks(selector = "Countdown", receiver, label = "Resume", fluent(group = "State", order = 21))]
    pub(crate) fn resume(context: &mut StoryHostContext, timer: Countdown) -> Result<Countdown, NativeError> {
        context.clock.get_mut(timer)?.running = true; Ok(timer)
    }
    #[hks(selector = "Countdown", receiver, label = "Reset", fluent(group = "Timer", order = 30))]
    pub(crate) fn reset(context: &mut StoryHostContext, timer: Countdown) -> Result<CountdownResetBuilder, NativeError> {
        context.clock.get_mut(timer)?;
        context.clock.insert(PendingTimer::Reset { timer: timer.0, duration: Duration::ZERO }).map(CountdownResetBuilder)
    }
    #[hks(name = "time", selector = "CountdownResetBuilder", receiver, label = "Duration", fluent(group = "Timing", order = 10))]
    pub(crate) fn reset_time(context: &mut StoryHostContext, builder: CountdownResetBuilder, #[hks(label = "Duration")] value: ScriptDuration) -> Result<CountdownResetBuilder, NativeError> {
        let value = crate::script::capabilities::duration(value)?;
        match context.clock.pending.get_mut(&builder.0) {
            Some(PendingTimer::Reset { duration, .. }) => *duration = value,
            _ => return Err(NativeError::message("invalid or committed countdown reset builder")),
        } Ok(builder)
    }
    #[hks(name = "commit", selector = "CountdownResetBuilder", receiver, statement_commit)]
    pub(crate) fn reset_commit(context: &mut StoryHostContext, builder: CountdownResetBuilder) -> Result<Countdown, NativeError> {
        let Some(PendingTimer::Reset { timer, duration }) = context.clock.pending.get(&builder.0) else {
            return Err(NativeError::message("invalid or committed countdown reset builder"));
        };
        let (timer, duration) = (Countdown(*timer), *duration);
        let state = context.clock.get_mut(timer)?;
        state.remaining = duration;
        state.elapsed = Duration::ZERO;
        context.clock.pending.remove(&builder.0);
        Ok(timer)
    }
    #[hks(selector = "Countdown", receiver, label = "Dispose", fluent(group = "Timer", order = 40))]
    pub(crate) fn dispose(context: &mut StoryHostContext, timer: Countdown) -> Result<(), NativeError> {
        context.clock.get_mut(timer)?;
        context.clock.timers.remove(&timer.0); Ok(())
    }
}
impl StoryNativeHost {
    pub(crate) fn named_countdowns(&self) -> BTreeMap<String, Duration> {
        self.context.clock.timers.values().filter_map(|timer| timer.name.as_ref().map(|name| (name.clone(), timer.remaining))).collect()
    }
    pub(crate) fn due_navigation(&self) -> Option<u64> {
        self.context.clock.timers.iter().find_map(|(&id, timer)| (timer.running && timer.remaining.is_zero() && timer.navigation.is_some()).then_some(id))
    }
    pub(crate) fn deadline_navigation(&self, id: u64) -> Option<&NavigationRequest> {
        self.context.clock.timers.get(&id).filter(|timer| timer.running)?.navigation.as_ref()
    }
    pub(crate) fn expire_navigation(&mut self, id: u64) -> Option<NavigationRequest> {
        let timer = self.context.clock.timers.get_mut(&id)?;
        if !timer.running { return None; }
        timer.elapsed += timer.remaining;
        timer.remaining = Duration::ZERO;
        timer.running = false;
        timer.navigation.take()
    }
    pub(crate) fn advance_time(&mut self, delta: Duration) -> bool { self.context.clock.advance(delta) }
    pub(crate) fn restore_clock_observation(&mut self, call: &hiraku_script::BuiltinCall, value: &Value) -> Result<(), NativeError> {
        let Some(Value::Handle { type_id: 57, id }) = &call.receiver else { return Err(NativeError::message("recorded countdown observation has an invalid receiver")); };
        let Value::Duration(value) = value else { return Err(NativeError::message("recorded countdown observation must be Duration")); };
        let value = super::duration(*value)?;
        let elapsed = self.registry.name(call.builtin) == Some("Countdown.elapsed");
        let timer = self.context.clock.get_mut(Countdown(*id))?;
        let total = timer.remaining + timer.elapsed;
        if value > total { return Err(NativeError::message("recorded countdown observation exceeds timer budget")); }
        if elapsed { timer.elapsed = value; timer.remaining = total - value; }
        else { timer.remaining = value; timer.elapsed = total - value; }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn timer(context: &mut StoryHostContext, nanos: i64) -> Countdown {
        let builder = factory::countdown(context).unwrap();
        let builder = methods::time(context, builder, ScriptDuration::from_nanos(nanos)).unwrap();
        methods::commit(context, builder).unwrap()
    }
    #[test]
    fn nanosecond_countdown_pause_reset_and_restore_preserve_identity() {
        let mut host = StoryNativeHost::new();
        let timer = timer(&mut host.context, 5);
        methods::named(&mut host.context, timer, "alice".into()).unwrap();
        host.advance_time(Duration::from_nanos(1));
        assert_eq!(methods::remaining(&mut host.context, timer).unwrap().as_nanos(), 4);
        assert_eq!(methods::elapsed(&mut host.context, timer).unwrap().as_nanos(), 1);
        methods::pause(&mut host.context, timer).unwrap();
        host.advance_time(Duration::from_secs(60));
        let mut host = StoryNativeHost::restore(host.snapshot());
        assert_eq!(methods::remaining(&mut host.context, timer).unwrap().as_nanos(), 4);
        let reset = methods::reset(&mut host.context, timer).unwrap();
        let snapshot = host.snapshot();
        assert!(methods::reset_time(&mut host.context, reset, ScriptDuration::from_nanos(-1)).is_err());
        assert_eq!(host.snapshot(), snapshot);
        let reset = methods::reset_time(&mut host.context, reset, ScriptDuration::from_nanos(9)).unwrap();
        assert_eq!(methods::reset_commit(&mut host.context, reset).unwrap().0, timer.0);
        assert_eq!(methods::elapsed(&mut host.context, timer).unwrap(), ScriptDuration::ZERO);
        assert!(methods::reset_commit(&mut host.context, reset).is_err());
        methods::dispose(&mut host.context, timer).unwrap();
        assert!(methods::remaining(&mut host.context, timer).is_err());
    }
    #[test]
    fn countdown_surface_is_typed_and_legacy_units_are_rejected() {
        crate::script::capabilities::compile_story_bytecode("clock.hks", "fn arm(timer: Countdown) -> Countdown { timer.named(\"alice\").onExpire(\"next.hks\") }\nlet timer = clock.countdown().time(5s).pause().resume().pause()\narm(timer)\nlet left: Duration = timer.remaining()\nlet used: Duration = timer.elapsed()\ntimer.reset().time(1ms)\ntimer.pause()\ntimer.resume()\ntimer.dispose()").unwrap();
        for source in ["clock.countdown(5)", "clock.countdown().time(5)", "let timer = clock.countdown().time(1s)\ntimer.reset(5)"] {
            assert!(super::super::compile_story_bytecode("clock.hks", source).is_err());
        }
    }
    #[test]
    fn draft_running_policy_commits_atomically_and_identity_can_arm_expiration_later() {
        let mut host = StoryNativeHost::new();
        let builder = factory::countdown(&mut host.context).unwrap();
        let builder = methods::time(&mut host.context, builder, ScriptDuration::from_nanos(2)).unwrap();
        let builder = methods::builder_pause(&mut host.context, builder).unwrap();
        assert!(host.context.clock.timers.is_empty());
        assert!(!host.advance_time(Duration::from_secs(60)));
        let builder = methods::builder_resume(&mut host.context, builder).unwrap();
        let builder = methods::builder_pause(&mut host.context, builder).unwrap();
        let timer = methods::commit(&mut host.context, builder).unwrap();
        assert!(!host.context.clock.timers[&timer.0].running);
        methods::set_identity_on_expire(&mut host.context, timer, "next.hks".into()).unwrap();
        let snapshot = host.snapshot();
        assert!(methods::set_identity_on_expire(&mut host.context, timer, "".into()).is_err());
        assert_eq!(host.snapshot(), snapshot);
        let mut host = StoryNativeHost::restore(snapshot);
        assert!(!host.advance_time(Duration::from_secs(60)));
        assert!(host.due_navigation().is_none());
        assert_eq!(methods::remaining(&mut host.context, timer).unwrap().as_nanos(), 2);
        methods::resume(&mut host.context, timer).unwrap();
        assert!(host.advance_time(Duration::from_nanos(2)));
        assert_eq!(host.due_navigation(), Some(timer.0));
        assert!(host.expire_navigation(timer.0).is_some());
        assert!(host.due_navigation().is_none());
        assert!(methods::set_identity_on_expire(&mut host.context, Countdown(u64::MAX), "missing.hks".into()).is_err());
    }
}

#[cfg(test)]
mod replay_tests {
    use super::*;
    use crate::script::{story::{StoryRuntime, StoryRuntimeEvent}};

    fn wait(runtime: &mut StoryRuntime) {
        loop {
            match runtime.step().unwrap() {
                Some(StoryRuntimeEvent::Wait(_)) => return,
                Some(_) => (),
                None => panic!("expected dialogue boundary"),
            }
        }
    }
    fn logged(runtime: &mut StoryRuntime) -> String {
        loop {
            match runtime.step().unwrap() {
                Some(StoryRuntimeEvent::Effect(crate::script::capabilities::StoryEffect::Log(value))) => return value,
                Some(_) => (),
                None => panic!("expected countdown observation"),
            }
        }
    }
    #[test]
    fn duration_observations_restore_both_remaining_and_elapsed_when_replaying() {
        let code = crate::script::capabilities::compile_story_bytecode("clock.hks",
            "let timer = clock.countdown().time(10s)\nnarrate(\"Alice\")\nlog((timer.elapsed() / 1s).toString())\nnarrate(\"Bob\")\nlog((timer.remaining() / 1s).toString())").unwrap();
        let mut live = StoryRuntime::new(code.clone()).unwrap();
        wait(&mut live);
        live.advance_time(Duration::from_secs(2));
        live.resume(Value::Unit).unwrap();
        assert_eq!(logged(&mut live), "2");
        let (trace, unrecordable) = live.take_native_trace();
        assert!(!unrecordable);
        assert_eq!(trace.len(), 1);
        let mut restored = StoryRuntime::restore(code.clone(), live.snapshot().unwrap()).unwrap();
        let mut replay = StoryRuntime::new(code).unwrap();
        replay.replay_inputs(trace);
        wait(&mut replay);
        replay.resume(Value::Unit).unwrap();
        assert_eq!(logged(&mut replay), "2");
        replay.finish_replay();
        for runtime in [&mut restored, &mut replay] {
            wait(runtime);
            runtime.advance_time(Duration::from_secs(1));
            runtime.resume(Value::Unit).unwrap();
            assert_eq!(logged(runtime), "7");
        }
    }
    #[test]
    fn committed_expiration_navigation_and_names_survive_restore() {
        let code = crate::script::capabilities::compile_story_bytecode("clock.hks",
            "let timer = clock.countdown().time(0.000000001s).named(\"alice\").onExpire(\"next.hks\")\nnarrate(\"Alice\")").unwrap();
        let mut runtime = StoryRuntime::new(code.clone()).unwrap();
        wait(&mut runtime);
        assert_eq!(runtime.named_countdowns()["alice"], Duration::from_nanos(1));
        let mut runtime = StoryRuntime::restore(code, runtime.snapshot().unwrap()).unwrap();
        assert!(runtime.advance_time(Duration::from_nanos(1)));
        assert_eq!(runtime.named_countdowns()["alice"], Duration::ZERO);
    }
}
