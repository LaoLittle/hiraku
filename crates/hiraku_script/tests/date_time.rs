//! Prelude `DateTime` (std/core.hks): calendar math, formatting and shadowing.

use hiraku_script::{
    BuiltinId, BuiltinManifest, Bytecode, Vm, VmError, VmEvent, compile_with_manifest,
    parse_program,
};

fn compile_single(source: &str) -> Bytecode {
    let program = parse_program(source).expect("test source parses");
    let manifest = BuiltinManifest::new(Vec::<(String, BuiltinId)>::new());
    compile_with_manifest(&program, 1, &manifest).expect("test source compiles")
}

fn run_single(source: &str) -> Result<(), VmError> {
    let mut vm = Vm::new(compile_single(source)).expect("vm init");
    loop {
        match vm.step()? {
            Some(VmEvent::Completed(_)) | None => return Ok(()),
            Some(VmEvent::Statement(_)) | Some(VmEvent::BudgetExhausted) => {}
            Some(other) => panic!("unexpected vm event: {other:?}"),
        }
    }
}

fn is_leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

/// Independent (naive, year-by-year) proleptic Gregorian reference.
fn naive_civil(mut days: i64) -> (i64, i64, i64) {
    let year_len = |y: i64| if is_leap(y) { 366 } else { 365 };
    let mut year = 1970;
    while days < 0 {
        year -= 1;
        days += year_len(year);
    }
    while days >= year_len(year) {
        days -= year_len(year);
        year += 1;
    }
    let lengths = [31, if is_leap(year) { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let mut month = 1;
    for len in lengths {
        if days < len {
            break;
        }
        days -= len;
        month += 1;
    }
    (year, month, days + 1)
}

#[test]
fn prelude_date_time_matches_naive_calendar_reference() {
    let mut seed: u64 = 0x5eed_da7e;
    let mut assertions = String::new();
    for _ in 0..160 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        // Instants across roughly 0400..3500 CE, including pre-epoch values.
        let millis = ((seed >> 11) % 97_000_000_000_000) as i64 - 50_000_000_000_000;
        let offset = ((seed >> 7) % 1_681) as i64 - 840;
        let local = millis + offset * 60_000;
        let days = local.div_euclid(86_400_000);
        let of_day = local.rem_euclid(86_400_000);
        let (y, m, d) = naive_civil(days);
        let weekday = (days + 3).rem_euclid(7) + 1;
        let expected = (
            y,
            m,
            d,
            of_day / 3_600_000,
            of_day / 60_000 % 60,
            of_day / 1_000 % 60,
            of_day % 1_000,
            weekday,
        );
        assertions.push_str(&format!(
            "check({millis}, {offset}, {expected:?})\n"
        ));
    }
    let source = format!(
        r#"
let .{{ assertEquals }} = std.testing
fn check(ms: Int, offset: Int, expected: (Int, Int, Int, Int, Int, Int, Int, Int)) {{
    let t = DateTime.fromUnixMillis(ms, offset)
    assertEquals((t.year, t.month, t.day, t.hour, t.minute, t.second, t.millisecond, t.weekday), expected)
    assertEquals(t.toUtc().unixMillis, ms)
    let back = DateTime.fromParts(t.year, t.month, t.day, t.hour, t.minute, t.second, offset)
    if offset >= -1080 && offset <= 1080 {{
        assertEquals(back!.unixMillis, ms - t.millisecond)
    }}
}}
{assertions}"#
    );
    run_single(&source).expect("DateTime matches the naive calendar reference");
}

#[test]
fn prelude_date_time_day_sweep_round_trips_and_advances() {
    run_single(
        r#"
let .{ assertEquals, assertTrue } = std.testing
var day = -146097 - 800
while day < -146097 + 800 {
    let (y, m, d) = DateTime.civilFromDays(day)
    assertEquals(DateTime.daysFromCivil(y, m, d), day)
    let (ny, nm, nd) = DateTime.civilFromDays(day + 1)
    if nd == 1 {
        assertEquals(d, DateTime.daysInMonth(y, m))
        assertTrue((nm == m + 1 && ny == y) || (nm == 1 && m == 12 && ny == y + 1))
    } else {
        assertEquals((ny, nm, nd), (y, m, d + 1))
    }
    day += 1
}
"#,
    )
    .expect("day sweep across a 400-year era boundary");
}

#[test]
fn prelude_date_time_formats_iso_8601_and_serializes() {
    run_single(
        r#"
let .{ assertEquals } = std.testing
let t = DateTime.fromParts(2027, 1, 2, 17, 15, 35, 480)!
assertEquals(t.toString(), "2027-01-02T17:15:35+08:00")
assertEquals(t.withOffset(-330).toString(), "2027-01-02T03:45:35-05:30")
assertEquals(t.toUtc().toString(), "2027-01-02T09:15:35Z")
assertEquals((t - 1ms).toString(), "2027-01-02T17:15:34.999+08:00")
assertEquals(deserialize<DateTime>(serialize(t)), t)
assertEquals(t - DateTime.fromUnixMillis(0), t.unixMillis * 1ms)
"#,
    )
    .expect("formatting and serialization");
}

#[test]
fn prelude_date_time_is_a_shared_two_field_struct_and_can_be_shadowed() {
    let bytecode = compile_single("let t: DateTime = DateTime.fromUnixMillis(0)\n");
    assert!(
        bytecode.symbols.find("DateTime").is_some(),
        "prelude DateTime must use the shared global name"
    );
    run_single(
        r#"
let .{ assertEquals } = std.testing
struct DateTime { label: String }
assertEquals(DateTime.{ label: "mine" }.label, "mine")
"#,
    )
    .expect("a user struct may shadow the prelude DateTime");
}

fn date_time_functions(bytecode: &Bytecode) -> Vec<String> {
    bytecode
        .functions()
        .iter()
        .filter_map(|function| bytecode.symbols.resolve(function.name))
        .filter(|name| name.starts_with("DateTime::"))
        .map(str::to_owned)
        .collect()
}

fn clock_manifest() -> BuiltinManifest {
    use hiraku_script::{FunctionSignature, NativeEffect, ScriptType, Value, native::NativeRegistry};
    use std::collections::BTreeMap;
    let mut registry = NativeRegistry::<()>::new();
    let date_time = ScriptType::Struct {
        name: registry.define_type("DateTime"),
        arguments: Vec::new(),
        fields: BTreeMap::from([
            ("unixMillis".to_string(), ScriptType::Int),
            ("utcOffsetMinutes".to_string(), ScriptType::Int),
        ]),
        field_order: vec!["unixMillis".to_string(), "utcOffsetMinutes".to_string()],
    };
    let now = registry
        .register_selector_raw_fn("clock", "now", NativeEffect::Query, |_, _| Ok(Value::Unit))
        .unwrap();
    registry
        .set_signature(
            now,
            FunctionSignature {
                receiver: None,
                parameters: Vec::new(),
                variadic: None,
                result: date_time,
                auto_bounds: Vec::new(),
            },
        )
        .unwrap();
    registry.manifest()
}

#[test]
fn unused_prelude_date_time_methods_are_not_compiled_into_modules() {
    // Common names (`toString`, `<`, `+`) must not import DateTime's methods.
    let bytecode = compile_single("let s = 5.toString()\nlet b = 1 < 2\nvar n = 0\nn += 1\nlet d = 1ms + 2ms\n");
    assert_eq!(date_time_functions(&bytecode), Vec::<String>::new());

    // Only the referenced properties/methods and their dependencies are imported.
    let bytecode = compile_single("let t = DateTime.fromUnixMillis(0)\nlet w = t.weekday\n");
    let functions = date_time_functions(&bytecode);
    for expected in ["DateTime::fromUnixMillis", "DateTime::get#weekday", "DateTime::localDays", "DateTime::floorMod"] {
        assert!(functions.iter().any(|name| name == expected), "missing {expected}: {functions:?}");
    }
    for unused in ["DateTime::fromParts", "DateTime::get#dayOfYear", "DateTime::isLeapYear"] {
        assert!(!functions.iter().any(|name| name == unused), "unexpected {unused}: {functions:?}");
    }
}

#[test]
fn native_signatures_admit_prelude_date_time_methods_on_demand() {
    let manifest = clock_manifest();
    let compile = |source: &str| {
        compile_with_manifest(&parse_program(source).unwrap(), 1, &manifest)
            .expect("source compiles against the clock manifest")
    };
    // A native returning DateTime imports its properties/methods without naming the type.
    let functions = date_time_functions(&compile("let y = clock.now().year\n"));
    assert!(functions.iter().any(|name| name == "DateTime::get#year"), "{functions:?}");
    // Merely having the native in the manifest costs nothing.
    assert_eq!(date_time_functions(&compile("let x = 1 < 2\n")), Vec::<String>::new());
}
