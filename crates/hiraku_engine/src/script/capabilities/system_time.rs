//! Cross-platform read-only host clock queries for Story and UI scripts.
//!
//! Delegates wall-clock and local UTC offset resolution directly to the `time`
//! crate (`local-offset` + `wasm-bindgen` features across Unix, Windows, and
//! WebAssembly), falling back cleanly to `time::OffsetDateTime::now_utc()`
//! (UTC offset 0) if the OS timezone offset cannot be determined.
//!
//! `time.local()` / `time.utc()` return the prelude `DateTime` struct
//! (`hiraku_script` `std/core.hks`), which stores only `unixMillis` and
//! `utcOffsetMinutes`; calendar fields are computed lazily by script methods.

use std::collections::BTreeMap;

use hiraku_script::native::{NativeError, NativeRegistry};
use hiraku_script::{
    FunctionSignature, IndexMap, NativeAuthoringMeta, NativeEffect, NativeReplayPolicy, ScriptType,
    SymbolId, Value,
};

use super::StoryHostContext;
use crate::script::ui_vm::UiVmContext;

/// Raw wall-clock sample returned by the platform clock or a test override.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SystemClockSample {
    pub(crate) unix_millis: i64,
    pub(crate) unix_nanos: i128,
    pub(crate) utc_offset_minutes: i64,
}

impl SystemClockSample {
    #[cfg(test)]
    pub(crate) fn from_millis_and_offset(unix_millis: i64, utc_offset_minutes: i64) -> Self {
        Self {
            unix_millis,
            unix_nanos: i128::from(unix_millis) * 1_000_000,
            utc_offset_minutes,
        }
    }
}

#[cfg(test)]
mod test_override {
    use super::SystemClockSample;
    use std::cell::RefCell;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicI64, Ordering};

    type ClockFn = Arc<dyn Fn() -> SystemClockSample + Send + Sync>;

    thread_local! {
        static CLOCK_OVERRIDE: RefCell<Option<ClockFn>> = const { RefCell::new(None) };
    }

    pub(crate) fn current() -> Option<SystemClockSample> {
        CLOCK_OVERRIDE.with(|slot| slot.borrow().as_ref().map(|clock| clock()))
    }

    /// Thread-local RAII guard that overrides the system clock for deterministic tests.
    pub(crate) struct TestClockGuard {
        previous: Option<ClockFn>,
    }

    impl TestClockGuard {
        pub(crate) fn new(clock: ClockFn) -> Self {
            let previous = CLOCK_OVERRIDE.with(|slot| slot.borrow_mut().replace(clock));
            Self { previous }
        }

        pub(crate) fn fixed(unix_millis: i64, utc_offset_minutes: i64) -> Self {
            let sample = SystemClockSample::from_millis_and_offset(unix_millis, utc_offset_minutes);
            Self::new(Arc::new(move || sample))
        }
    }

    impl Drop for TestClockGuard {
        fn drop(&mut self) {
            let previous = self.previous.take();
            CLOCK_OVERRIDE.with(|slot| {
                *slot.borrow_mut() = previous;
            });
        }
    }

    /// Mutable thread-safe test clock handle for advancing time across live vs replay runs.
    #[derive(Clone)]
    pub(crate) struct TestClockController {
        unix_millis: Arc<AtomicI64>,
        utc_offset_minutes: Arc<AtomicI64>,
    }

    impl TestClockController {
        pub(crate) fn new(unix_millis: i64, utc_offset_minutes: i64) -> (Self, TestClockGuard) {
            let controller = Self {
                unix_millis: Arc::new(AtomicI64::new(unix_millis)),
                utc_offset_minutes: Arc::new(AtomicI64::new(utc_offset_minutes)),
            };
            let millis = Arc::clone(&controller.unix_millis);
            let offset = Arc::clone(&controller.utc_offset_minutes);
            let guard = TestClockGuard::new(Arc::new(move || {
                SystemClockSample::from_millis_and_offset(
                    millis.load(Ordering::SeqCst),
                    offset.load(Ordering::SeqCst),
                )
            }));
            (controller, guard)
        }

        pub(crate) fn set(&self, unix_millis: i64, utc_offset_minutes: i64) {
            self.unix_millis.store(unix_millis, Ordering::SeqCst);
            self.utc_offset_minutes
                .store(utc_offset_minutes, Ordering::SeqCst);
        }

        pub(crate) fn advance_millis(&self, delta_millis: i64) {
            self.unix_millis.fetch_add(delta_millis, Ordering::SeqCst);
        }
    }
}

#[cfg(test)]
pub(crate) use test_override::{TestClockController, TestClockGuard};

/// Returns the current cross-platform host wall-clock sample without ever panicking.
pub(crate) fn now_sample() -> SystemClockSample {
    #[cfg(test)]
    if let Some(sample) = test_override::current() {
        return sample;
    }
    platform_now_sample()
}

/// Returns current UTC Unix timestamp in nanoseconds across native and wasm32.
pub(crate) fn now_unix_nanos() -> i128 {
    now_sample().unix_nanos
}

/// Returns the current UTC Unix timestamp in whole seconds.
pub(crate) fn now_unix_seconds() -> i64 {
    now_sample().unix_millis.div_euclid(1_000)
}

/// Returns the current UTC Unix timestamp in whole milliseconds.
pub(crate) fn now_unix_millis() -> i64 {
    now_sample().unix_millis
}

fn platform_now_sample() -> SystemClockSample {
    let dt = time::OffsetDateTime::now_local()
        .unwrap_or_else(|_| time::OffsetDateTime::now_utc());
    let unix_nanos = dt.unix_timestamp_nanos();
    let unix_millis = i64::try_from(unix_nanos.div_euclid(1_000_000)).unwrap_or(0);
    let utc_offset_minutes = i64::from(dt.offset().whole_seconds() / 60);
    SystemClockSample {
        unix_millis,
        unix_nanos,
        utc_offset_minutes,
    }
}

/// Canonical name of the prelude `DateTime` struct (`hiraku_script` `std/core.hks`).
pub(crate) const DATE_TIME_TYPE: &str = "DateTime";

/// Builds the `ScriptType::Struct` matching the prelude `struct DateTime
/// { unixMillis: Int, utcOffsetMinutes: Int }`, interning its name in `registry`.
pub(crate) fn date_time_script_type<C>(registry: &mut NativeRegistry<C>) -> ScriptType {
    ScriptType::Struct {
        name: registry.define_type(DATE_TIME_TYPE),
        arguments: Vec::new(),
        fields: BTreeMap::from([
            ("unixMillis".to_string(), ScriptType::Int),
            ("utcOffsetMinutes".to_string(), ScriptType::Int),
        ]),
        field_order: vec!["unixMillis".to_string(), "utcOffsetMinutes".to_string()],
    }
}

/// Encodes one clock sample as a prelude `DateTime` value. Calendar fields are
/// computed lazily by the script-side methods, so only the two stored fields
/// cross the native boundary (and the Story replay trace).
pub(crate) fn date_time_value(type_id: SymbolId, unix_millis: i64, utc_offset_minutes: i64) -> Value {
    Value::Typed {
        type_id,
        value: Box::new(Value::Map(IndexMap::from([
            ("unixMillis".to_string(), Value::Int(unix_millis)),
            ("utcOffsetMinutes".to_string(), Value::Int(utc_offset_minutes)),
        ]))),
    }
}

/// Current host clock as a local-offset `DateTime` (one atomic sample).
fn local_date_time(type_id: SymbolId) -> Value {
    let sample = now_sample();
    date_time_value(type_id, sample.unix_millis, sample.utc_offset_minutes)
}

/// Current host clock as a UTC `DateTime` (`utcOffsetMinutes == 0`).
fn utc_date_time(type_id: SymbolId) -> Value {
    date_time_value(type_id, now_sample().unix_millis, 0)
}

fn zero_arg_signature(result: ScriptType) -> FunctionSignature {
    FunctionSignature {
        receiver: None,
        parameters: Vec::new(),
        variadic: None,
        result,
        auto_bounds: Vec::new(),
    }
}

fn check_zero_args(call: &hiraku_script::BuiltinCall) -> Result<(), NativeError> {
    if !call.arguments.is_empty() {
        return Err(NativeError::Arity {
            expected: 0,
            actual: call.arguments.len(),
        });
    }
    Ok(())
}

/// Registers read-only `time.*` queries (`local`/`utc` return the prelude
/// `DateTime`; `unixSeconds`/`unixMillis` return `Int`) in the Story VM with
/// [`NativeReplayPolicy::RecordResult`] so trace replay and save/load remain
/// 100% deterministic.
pub(crate) fn register_story(registry: &mut NativeRegistry<StoryHostContext>) {
    let date_time_ty = date_time_script_type(registry);
    let ScriptType::Struct { name: date_time_id, .. } = date_time_ty else {
        unreachable!("DateTime is a struct type")
    };

    let local_id = registry
        .register_selector_raw_fn("time", "local", NativeEffect::Query, move |_, call| {
            check_zero_args(call)?;
            Ok(local_date_time(date_time_id))
        })
        .expect("story time.local registers once");
    registry
        .set_signature(local_id, zero_arg_signature(date_time_ty.clone()))
        .expect("story time.local signature");
    registry
        .set_replay_policy(local_id, NativeReplayPolicy::RecordResult)
        .expect("story time.local replay policy");
    registry
        .set_authoring_metadata(
            local_id,
            NativeAuthoringMeta::new()
                .with_display_label("Local Time")
                .with_category("Time")
                .with_doc(
                    "`time.local() -> DateTime`: samples the host clock once and returns a \
                     `DateTime` at the device's local UTC offset. Derived calendar fields are \
                     lazy computed properties (`year`, `month` 1..=12, `day`, `hour`, `minute`, \
                     `second`, `millisecond`, ISO `weekday` 1=Mon..=7=Sun, `dayOfYear`, \
                     `unixSeconds`); stored fields are `unixMillis` and `utcOffsetMinutes`; \
                     conversion methods are `toUtc()`, `withOffset(minutes)`, and `toString()`. \
                     Recorded in story traces for deterministic replay.",
                ),
        )
        .expect("story time.local authoring metadata");

    let utc_id = registry
        .register_selector_raw_fn("time", "utc", NativeEffect::Query, move |_, call| {
            check_zero_args(call)?;
            Ok(utc_date_time(date_time_id))
        })
        .expect("story time.utc registers once");
    registry
        .set_signature(utc_id, zero_arg_signature(date_time_ty))
        .expect("story time.utc signature");
    registry
        .set_replay_policy(utc_id, NativeReplayPolicy::RecordResult)
        .expect("story time.utc replay policy");
    registry
        .set_authoring_metadata(
            utc_id,
            NativeAuthoringMeta::new()
                .with_display_label("UTC Time")
                .with_category("Time")
                .with_doc(
                    "`time.utc() -> DateTime`: samples the host clock once and returns a \
                     `DateTime` in UTC (`utcOffsetMinutes == 0`). Recorded in story traces for deterministic replay.",
                ),
        )
        .expect("story time.utc authoring metadata");

    let unix_secs_id = registry
        .register_selector_raw_fn("time", "unixSeconds", NativeEffect::Query, |_, call| {
            check_zero_args(call)?;
            Ok(Value::Int(now_unix_seconds()))
        })
        .expect("story time.unixSeconds registers once");
    registry
        .set_signature(unix_secs_id, zero_arg_signature(ScriptType::Int))
        .expect("story time.unixSeconds signature");
    registry
        .set_replay_policy(unix_secs_id, NativeReplayPolicy::RecordResult)
        .expect("story time.unixSeconds replay policy");
    registry
        .set_authoring_metadata(
            unix_secs_id,
            NativeAuthoringMeta::new()
                .with_display_label("Unix Timestamp (Seconds)")
                .with_category("Time")
                .with_doc(
                    "Returns the current UTC Unix timestamp in whole seconds. \
                     Recorded in story traces for deterministic replay.",
                ),
        )
        .expect("story time.unixSeconds authoring metadata");

    let unix_millis_id = registry
        .register_selector_raw_fn("time", "unixMillis", NativeEffect::Query, |_, call| {
            check_zero_args(call)?;
            Ok(Value::Int(now_unix_millis()))
        })
        .expect("story time.unixMillis registers once");
    registry
        .set_signature(unix_millis_id, zero_arg_signature(ScriptType::Int))
        .expect("story time.unixMillis signature");
    registry
        .set_replay_policy(unix_millis_id, NativeReplayPolicy::RecordResult)
        .expect("story time.unixMillis replay policy");
    registry
        .set_authoring_metadata(
            unix_millis_id,
            NativeAuthoringMeta::new()
                .with_display_label("Unix Timestamp (Milliseconds)")
                .with_category("Time")
                .with_doc(
                    "Returns the current UTC Unix timestamp in whole milliseconds. \
                     Recorded in story traces for deterministic replay.",
                ),
        )
        .expect("story time.unixMillis authoring metadata");
}

/// Registers read-only `time.local() -> DateTime`, `time.utc() -> DateTime`, and
/// `time.unixMillis() -> Int` queries in the UI VM alongside the existing `time` global record
/// (`time.elapsedSeconds: Duration`, `time.unixSeconds: Duration`).
pub(crate) fn register_ui(registry: &mut NativeRegistry<UiVmContext>) {
    let date_time_ty = date_time_script_type(registry);
    let ScriptType::Struct { name: date_time_id, .. } = date_time_ty else {
        unreachable!("DateTime is a struct type")
    };

    let local_id = registry
        .register_selector_raw_fn("time", "local", NativeEffect::Query, move |_, call| {
            check_zero_args(call)?;
            Ok(local_date_time(date_time_id))
        })
        .expect("ui time.local registers once");
    registry
        .set_signature(local_id, zero_arg_signature(date_time_ty.clone()))
        .expect("ui time.local signature");
    registry
        .set_authoring_metadata(
            local_id,
            NativeAuthoringMeta::new()
                .with_display_label("Local Time")
                .with_category("Time")
                .with_doc(
                    "`time.local() -> DateTime`: samples the host clock once and returns a \
                     `DateTime` at the device's local UTC offset. Derived calendar fields are \
                     lazy computed properties (`year`, `month` 1..=12, `day`, `hour`, `minute`, \
                     `second`, `millisecond`, ISO `weekday` 1=Mon..=7=Sun, `dayOfYear`, \
                     `unixSeconds`); stored fields are `unixMillis` and `utcOffsetMinutes`; \
                     conversion methods are `toUtc()`, `withOffset(minutes)`, and `toString()`. \
                     Lazily schedules 1-second UI updates when observed.",
                ),
        )
        .expect("ui time.local authoring metadata");

    let utc_id = registry
        .register_selector_raw_fn("time", "utc", NativeEffect::Query, move |_, call| {
            check_zero_args(call)?;
            Ok(utc_date_time(date_time_id))
        })
        .expect("ui time.utc registers once");
    registry
        .set_signature(utc_id, zero_arg_signature(date_time_ty))
        .expect("ui time.utc signature");
    registry
        .set_authoring_metadata(
            utc_id,
            NativeAuthoringMeta::new()
                .with_display_label("UTC Time")
                .with_category("Time")
                .with_doc(
                    "`time.utc() -> DateTime`: samples the host clock once and returns a \
                     `DateTime` in UTC (`utcOffsetMinutes == 0`). Lazily schedules 1-second UI updates when observed.",
                ),
        )
        .expect("ui time.utc authoring metadata");

    let unix_millis_id = registry
        .register_selector_raw_fn("time", "unixMillis", NativeEffect::Query, |_, call| {
            check_zero_args(call)?;
            Ok(Value::Int(now_unix_millis()))
        })
        .expect("ui time.unixMillis registers once");
    registry
        .set_signature(unix_millis_id, zero_arg_signature(ScriptType::Int))
        .expect("ui time.unixMillis signature");
    registry
        .set_authoring_metadata(
            unix_millis_id,
            NativeAuthoringMeta::new()
                .with_display_label("Unix Timestamp (Milliseconds)")
                .with_category("Time")
                .with_doc(
                    "Returns the current UTC Unix timestamp in whole milliseconds. \
                     Lazily schedules 1-second UI updates when observed.",
                ),
        )
        .expect("ui time.unixMillis authoring metadata");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::capabilities::{StoryEffect, compile_story_bytecode};
    use crate::script::story::{StoryRuntime, StoryRuntimeEvent};

    fn collect_logs(runtime: &mut StoryRuntime) -> Vec<String> {
        let mut logs = Vec::new();
        for _ in 0..128 {
            match runtime.step().expect("story steps cleanly") {
                Some(StoryRuntimeEvent::Effect(StoryEffect::Log(msg))) => logs.push(msg),
                Some(StoryRuntimeEvent::Wait(_)) => runtime.resume(Value::Unit).expect("resume"),
                Some(StoryRuntimeEvent::Completed(_)) => break,
                Some(_) | None => {}
            }
        }
        logs
    }

    fn story_logs(source: &str) -> (StoryRuntime, Vec<String>) {
        let code = compile_story_bytecode("time_test.hks", source).expect("time script compiles");
        let mut runtime = StoryRuntime::new(code).expect("runtime starts");
        let logs = collect_logs(&mut runtime);
        (runtime, logs)
    }

    #[test]
    fn host_clock_returns_sane_wall_time_in_multithreaded_process() {
        let handle = std::thread::spawn(|| {
            let sample = now_sample();
            assert!(sample.unix_millis > 1_700_000_000_000);
            assert_eq!(i128::from(sample.unix_millis), sample.unix_nanos.div_euclid(1_000_000));
            assert!((-18 * 60..=18 * 60).contains(&sample.utc_offset_minutes));
            assert!(now_unix_seconds() > 1_700_000_000);
            assert!(now_unix_millis() > 1_700_000_000_000);
        });
        handle.join().expect("worker thread must not panic");
    }

    #[test]
    fn date_time_value_stores_only_instant_and_offset() {
        let mut registry = NativeRegistry::<()>::new();
        let ty = date_time_script_type(&mut registry);
        let ScriptType::Struct { name, fields, field_order, arguments } = &ty else {
            panic!("DateTime must be a struct type: {ty:?}");
        };
        assert!(arguments.is_empty());
        assert_eq!(field_order, &["unixMillis".to_string(), "utcOffsetMinutes".to_string()]);
        assert_eq!(fields.len(), 2);
        assert_eq!(fields.get("unixMillis"), Some(&ScriptType::Int));
        assert_eq!(fields.get("utcOffsetMinutes"), Some(&ScriptType::Int));
        let Value::Typed { type_id, value } = date_time_value(*name, -1, 330) else {
            panic!("DateTime value must be typed");
        };
        assert_eq!(type_id, *name);
        assert_eq!(
            *value,
            Value::Map(IndexMap::from([
                ("unixMillis".to_string(), Value::Int(-1)),
                ("utcOffsetMinutes".to_string(), Value::Int(330)),
            ]))
        );
    }

    const STORY_TIME_SOURCE: &str = r#"
let loc: DateTime = time.local()
let u = time.utc()
let secs: Int = time.unixSeconds()
let ms: Int = time.unixMillis()
log(f"{loc.year}-{loc.month}-{loc.day} {loc.hour}:{loc.minute}:{loc.second}.{loc.millisecond} wd={loc.weekday} doy={loc.dayOfYear} off={loc.utcOffsetMinutes} s={loc.unixSeconds} ms={loc.unixMillis}")
log(f"{u.year}-{u.month}-{u.day} {u.hour}:{u.minute}:{u.second} wd={u.weekday} off={u.utcOffsetMinutes}")
log(loc.toString())
log(u.toString())
log(f"same={loc == u} delta={loc + 90s - u} ny={loc.withOffset(-300)}")
log(f"raw={secs}/{ms}")
"#;

    #[test]
    fn story_time_queries_compile_execute_and_replay_deterministically() {
        // 2026-07-05T22:30:45.789Z, local offset UTC+9 -> 2026-07-06 07:30:45 Mon
        let initial_ms = 1_783_290_645_789_i64;
        let (clock, _guard) = TestClockController::new(initial_ms, 540);

        let code = compile_story_bytecode("time_test.hks", STORY_TIME_SOURCE)
            .expect("time script compiles");
        let mut live = StoryRuntime::new(code.clone()).expect("live runtime starts");
        let live_logs = collect_logs(&mut live);
        assert_eq!(
            live_logs,
            vec![
                "2026-7-6 7:30:45.789 wd=1 doy=187 off=540 s=1783290645 ms=1783290645789",
                "2026-7-5 22:30:45 wd=7 off=0",
                "2026-07-06T07:30:45.789+09:00",
                "2026-07-05T22:30:45.789Z",
                "same=true delta=90s ny=2026-07-05T17:30:45.789-05:00",
                "raw=1783290645/1783290645789",
            ]
        );

        let (trace, unrecordable) = live.take_native_trace();
        assert!(!unrecordable, "time queries must be cleanly recordable");
        assert_eq!(trace.len(), 4, "all 4 time queries must be recorded");
        let crate::state::StoredValue::String(local_record) = &trace[0].1 else {
            panic!("recorded native result must be encoded HSON: {:?}", trace[0].1);
        };
        assert!(
            local_record.contains("unixMillis") && local_record.contains("utcOffsetMinutes"),
            "recorded DateTime must carry its two stored fields: {local_record}"
        );
        for eager in ["year", "month", "weekday", "unixSeconds"] {
            assert!(
                !local_record.contains(eager),
                "recorded DateTime must not carry eager field `{eager}`: {local_record}"
            );
        }

        // Advance wall clock by +2 days and change timezone before replaying!
        clock.set(initial_ms + 2 * 86_400_000 + 3_600_000, -480);

        let mut replay = StoryRuntime::new(code).expect("replay runtime starts");
        replay.replay_inputs(trace);
        let replay_logs = collect_logs(&mut replay);
        assert_eq!(
            replay_logs, live_logs,
            "replaying story trace must reproduce the exact original recorded DateTime values"
        );

        // A fresh live run observes the advanced clock, proving replay did not re-sample it.
        let (_, fresh_logs) = story_logs(STORY_TIME_SOURCE);
        assert_eq!(fresh_logs[2], "2026-07-07T15:30:45.789-08:00");
    }

    #[test]
    fn story_script_may_shadow_prelude_date_time() {
        let _guard = TestClockGuard::fixed(0, 60);
        let (_, logs) = story_logs(
            r#"
struct DateTime { label: String }
let mine = DateTime.{ label: "user" }
let now = time.local()
log(mine.label)
log(now.toString())
"#,
        );
        assert_eq!(logs, vec!["user", "1970-01-01T01:00:00+01:00"]);
    }

    #[test]
    fn story_time_functions_expose_authoring_docs_and_record_result_policy() {
        let manifest = crate::script::capabilities::story_manifest();
        for method in ["local", "utc", "unixSeconds", "unixMillis"] {
            let id = manifest
                .resolve_selector("time", method)
                .unwrap_or_else(|| panic!("time.{method} must be registered"));
            assert_eq!(
                manifest.replay_policy(id),
                Some(NativeReplayPolicy::RecordResult),
                "time.{method} must use RecordResult replay policy"
            );
            let meta = manifest
                .authoring_metadata(id)
                .unwrap_or_else(|| panic!("time.{method} must have authoring metadata"));
            assert!(
                meta.doc.as_deref().is_some_and(|d| !d.is_empty()),
                "time.{method} must have a docstring"
            );
            assert_eq!(meta.category.as_deref(), Some("Time"));
            let signature = manifest
                .signature(id)
                .unwrap_or_else(|| panic!("time.{method} must have a signature"));
            let expected = if matches!(method, "local" | "utc") { "DateTime" } else { "Int" };
            let result = match &signature.result {
                ScriptType::Struct { name, .. } => {
                    manifest.symbols().resolve(*name).unwrap_or("?").to_string()
                }
                ScriptType::Int => "Int".to_string(),
                other => format!("{other:?}"),
            };
            assert_eq!(result, expected, "time.{method} result type");
            if expected == "DateTime" {
                assert!(
                    meta.doc.as_deref().is_some_and(|d| d.contains("-> DateTime")),
                    "time.{method} hover doc must name DateTime"
                );
            }
        }
    }
}
