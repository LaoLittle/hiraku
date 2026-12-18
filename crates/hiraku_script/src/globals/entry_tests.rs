use std::collections::BTreeSet;

use super::*;
use crate::native::NativeRegistry;
use crate::{
    BuiltinManifest, CompiledProject, LinkedVm, LinkedVmEvent, NativeEffect, ObjectHeap,
    ScriptSource, Value, compile_project,
};

fn empty_manifest() -> BuiltinManifest {
    BuiltinManifest::new(Vec::<(String, crate::BuiltinId)>::new())
}

fn compile(sources: Vec<(&str, Option<&str>, &str)>, manifest: &BuiltinManifest) -> CompiledProject {
    compile_project(
        sources
            .into_iter()
            .map(|(path, namespace, source)| ScriptSource {
                path: path.into(),
                namespace: namespace.map(str::to_owned),
                source: source.into(),
            })
            .collect(),
        manifest,
    )
    .unwrap_or_else(|errors| panic!("project failed to compile: {errors:?}"))
}

fn run_vm<H>(
    mut vm: LinkedVm,
    registry: &NativeRegistry<H>,
    host: &mut H,
) -> (Value, GlobalFrame, ObjectHeap) {
    let mut last_value = Value::Unit;
    for _ in 0..10_000 {
        match vm.step().expect("VM step succeeds") {
            Some(LinkedVmEvent::Call(call)) => {
                let result = registry.call(host, &call).expect("native call succeeds");
                vm.resume(result).expect("VM resume succeeds");
            }
            Some(LinkedVmEvent::Statement(crate::StatementValue::Value(value))) => {
                last_value = value;
            }
            Some(LinkedVmEvent::Statement(_)) => {}
            Some(LinkedVmEvent::Completed(value)) => {
                let (globals, objects) = vm.into_globals_and_objects();
                let result = if value == Value::Unit { last_value } else { value };
                return (result, globals, objects);
            }
            event => panic!("unexpected VM event: {event:?}"),
        }
    }
    panic!("VM did not complete within step budget");
}

/// Mirror `ExecutionRuntime` story entry execution: initialize any uninitialized
/// library dependencies (`dep != entry`), then execute `entry` itself without
/// marking `entry` in `initialized_modules`.
fn run_entry_with_globals<H>(
    project: &CompiledProject,
    entry_path: &str,
    mut globals: GlobalFrame,
    mut objects: ObjectHeap,
    registry: &NativeRegistry<H>,
    host: &mut H,
) -> (Value, GlobalFrame, ObjectHeap) {
    let entry = project.paths[entry_path];
    let deps: Vec<_> = project.program.modules[entry.0 as usize]
        .initialization_order()
        .iter()
        .copied()
        .filter(|&id| id != entry)
        .collect();
    for dep in deps {
        let Some(dep_name) = project.program.modules[dep.0 as usize].name.as_deref() else {
            continue;
        };
        if globals.initialized_modules().contains(dep_name) {
            continue;
        }
        let vm = LinkedVm::from_globals(project.program.clone(), dep, globals, objects, false)
            .expect("create dependency initializer VM");
        let (_, next_globals, next_objects) = run_vm(vm, registry, host);
        globals = next_globals;
        objects = next_objects;
    }
    let vm = LinkedVm::from_globals(project.program.clone(), entry, globals, objects, true)
        .expect("create story entry VM");
    run_vm(vm, registry, host)
}

fn run_entry<H>(
    project: &CompiledProject,
    entry_path: &str,
    registry: &NativeRegistry<H>,
    host: &mut H,
) -> (Value, GlobalFrame, ObjectHeap) {
    let globals = GlobalFrame::new(project.program.globals.clone());
    let objects = ObjectHeap::default();
    run_entry_with_globals(project, entry_path, globals, objects, registry, host)
}

#[test]
fn aliasing_and_readonly_preserved_across_entry_import() {
    let registry = NativeRegistry::<()>::new();
    let manifest = registry.manifest();

    let v1 = compile(
        vec![(
            "entry.hks",
            None,
            r#"
global var shared_a = .{ count: 1 }
global var shared_b = shared_a
global var frozen_a = .{ tag: "locked" }
global var frozen_b = frozen_a
shared_b.count = 5
"#,
        )],
        &manifest,
    );
    let (_, mut frame1, mut heap1) = run_entry(&v1, "entry.hks", &registry, &mut ());
    frame1.set_read_only_globals(BTreeSet::from(["entry.frozen_a".into()]));
    frame1.freeze_read_only(&mut heap1).unwrap();

    // Confirm aliasing before export.
    let s_a = v1.program.globals.slot("entry.shared_a").unwrap();
    let s_b = v1.program.globals.slot("entry.shared_b").unwrap();
    assert_eq!(frame1.slots.get(s_a as usize), frame1.slots.get(s_b as usize));

    let exported = frame1.export_entry(&v1.program, BTreeSet::new()).unwrap();

    // Reorder all four globals in v2.
    let v2 = compile(
        vec![(
            "entry.hks",
            None,
            r#"
global var frozen_b = .{ tag: "init" }
global var shared_b = .{ count: 0 }
global var frozen_a = .{ tag: "init" }
global var shared_a = .{ count: 0 }
shared_a.count = shared_a.count + 10
shared_b.count
"#,
        )],
        &manifest,
    );
    assert_ne!(v1.program.globals.identity(), v2.program.globals.identity());

    // Exact-layout GlobalFrame::restore MUST still fail on reordered layout!
    assert!(GlobalFrame::restore(
        v2.program.globals.clone(),
        exported.frame.clone(),
        &heap1
    )
    .is_err());

    let mut imported = GlobalFrame::import_entry(&exported, &heap1, &v2.program).unwrap();

    // Verify alias identity preserved in v2.
    let s_a2 = v2.program.globals.slot("entry.shared_a").unwrap();
    let s_b2 = v2.program.globals.slot("entry.shared_b").unwrap();
    let f_a2 = v2.program.globals.slot("entry.frozen_a").unwrap();
    let f_b2 = v2.program.globals.slot("entry.frozen_b").unwrap();
    assert_eq!(
        imported.frame.slots.get(s_a2 as usize),
        imported.frame.slots.get(s_b2 as usize)
    );
    assert_eq!(
        imported.frame.slots.get(f_a2 as usize),
        imported.frame.slots.get(f_b2 as usize)
    );

    // Verify readonly flag moved to frozen_a's NEW slot, frozen_b stays non-readonly,
    // and the shared frozen object cannot be mutated through either alias.
    assert!(imported.frame.is_read_only(f_a2));
    assert!(!imported.frame.is_read_only(f_b2));
    let Value::Object(frozen_id) = imported.frame.slots.get(f_b2 as usize).unwrap() else {
        panic!("expected heap object for frozen record");
    };
    assert_eq!(
        imported
            .objects
            .set_member(frozen_id, "tag", Value::String("mutated".into())),
        Err(VmError::ReadOnlyValue)
    );

    // Execute v2 and confirm mutation through shared_a is observed via shared_b!
    let (result, _, _) = run_entry_with_globals(
        &v2,
        "entry.hks",
        imported.frame,
        imported.objects,
        &registry,
        &mut (),
    );
    assert_eq!(result, Value::Int(15));
}

#[test]
fn reordered_globals_map_by_canonical_name_and_execute_cleanly() {
    let registry = NativeRegistry::<()>::new();
    let manifest = registry.manifest();

    let v1 = compile(
        vec![(
            "entry.hks",
            None,
            r#"
global var alpha = 1
global var beta = "init"
global var gamma = false
alpha = 42
beta = "migrated"
gamma = true
"#,
        )],
        &manifest,
    );
    let (_, frame1, heap1) = run_entry(&v1, "entry.hks", &registry, &mut ());
    let exported = frame1.export_entry(&v1.program, BTreeSet::new()).unwrap();

    let v2 = compile(
        vec![(
            "entry.hks",
            None,
            r#"
global var gamma = false
global var alpha = 0
global var beta = "default"
(alpha, beta, gamma)
"#,
        )],
        &manifest,
    );
    assert_ne!(
        v1.program.globals.slot("entry.alpha"),
        v2.program.globals.slot("entry.alpha")
    );

    let imported = GlobalFrame::import_entry(&exported, &heap1, &v2.program).unwrap();
    let (result, _, _) = run_entry_with_globals(
        &v2,
        "entry.hks",
        imported.frame,
        imported.objects,
        &registry,
        &mut (),
    );
    assert_eq!(
        result,
        Value::Tuple(vec![
            Value::Int(42),
            Value::String("migrated".into()),
            Value::Bool(true),
        ])
    );
}

#[test]
fn added_compatible_global_in_entry_script_initializes_once() {
    let mut registry = NativeRegistry::<usize>::new();
    registry
        .register_fn("init_bonus", NativeEffect::Effect, |calls: &mut usize| {
            *calls += 1;
            Ok(500i64)
        })
        .unwrap();
    let manifest = registry.manifest();

    let v1 = compile(
        vec![(
            "entry.hks",
            None,
            r#"
global var score = 10
score = 99
"#,
        )],
        &manifest,
    );
    let mut calls = 0usize;
    let (_, frame1, heap1) = run_entry(&v1, "entry.hks", &registry, &mut calls);
    let exported = frame1.export_entry(&v1.program, BTreeSet::new()).unwrap();

    let v2 = compile(
        vec![(
            "entry.hks",
            None,
            r#"
global var score = 10
global var bonus = init_bonus()
score + bonus
"#,
        )],
        &manifest,
    );
    let imported = GlobalFrame::import_entry(&exported, &heap1, &v2.program).unwrap();
    let bonus_slot = v2.program.globals.slot("entry.bonus").unwrap();
    assert_eq!(
        imported.frame.slots.get(bonus_slot as usize),
        Some(Value::Uninitialized)
    );

    // First run executes `init_bonus()` once and keeps `score == 99`.
    let (result1, frame2, heap2) = run_entry_with_globals(
        &v2,
        "entry.hks",
        imported.frame,
        imported.objects,
        &registry,
        &mut calls,
    );
    assert_eq!(result1, Value::Int(599));
    assert_eq!(calls, 1);

    // Re-running v2 with the updated frame skips `init_bonus()` via GlobalInitialized.
    let (result2, _, _) =
        run_entry_with_globals(&v2, "entry.hks", frame2, heap2, &registry, &mut calls);
    assert_eq!(result2, Value::Int(599));
    assert_eq!(calls, 1);
}

#[test]
fn newly_required_imported_library_initializes_normally() {
    let registry = NativeRegistry::<()>::new();
    let manifest = registry.manifest();

    let v1 = compile(
        vec![("entry.hks", None, "global var score = 7\nscore = 9")],
        &manifest,
    );
    let (_, frame1, heap1) = run_entry(&v1, "entry.hks", &registry, &mut ());
    let exported = frame1.export_entry(&v1.program, BTreeSet::new()).unwrap();

    let v2 = compile(
        vec![
            ("bonus.hks", Some("bonus"), "global var multiplier = 3"),
            (
                "entry.hks",
                None,
                "let .{ multiplier } = @bonus\nglobal var score = 0\nscore * multiplier",
            ),
        ],
        &manifest,
    );
    let imported = GlobalFrame::import_entry(&exported, &heap1, &v2.program).unwrap();
    assert!(!imported.frame.initialized_modules().contains("bonus"));

    let (result, frame2, _) = run_entry_with_globals(
        &v2,
        "entry.hks",
        imported.frame,
        imported.objects,
        &registry,
        &mut (),
    );
    assert_eq!(result, Value::Int(27));
    assert!(frame2.initialized_modules().contains("bonus"));
}

#[test]
fn removed_global_omitted_while_dormant_global_preserved_and_reactivated() {
    let registry = NativeRegistry::<()>::new();
    let manifest = registry.manifest();

    let v1 = compile(
        vec![
            ("lib_a.hks", Some("lib_a"), "global var a_val = 10"),
            ("lib_b.hks", Some("lib_b"), "global var b_val = 20"),
            (
                "entry.hks",
                None,
                r#"
let a = @lib_a
let b = @lib_b
global var kept = 1
global var obsolete = 2
kept = a.a_val + 1
obsolete = b.b_val + 2
"#,
            ),
        ],
        &manifest,
    );
    let (_, frame1, heap1) = run_entry(&v1, "entry.hks", &registry, &mut ());
    assert!(frame1.initialized_modules().contains("lib_a"));
    assert!(frame1.initialized_modules().contains("lib_b"));

    let exported1 = frame1.export_entry(&v1.program, BTreeSet::new()).unwrap();

    // v2 drops `obsolete` from `entry.hks` AND narrows closure to omit `lib_b`.
    let v2 = compile(
        vec![
            ("lib_a.hks", Some("lib_a"), "global var a_val = 10"),
            (
                "entry.hks",
                None,
                r#"
let a = @lib_a
global var kept = 0
kept + a.a_val
"#,
            ),
        ],
        &manifest,
    );
    let imported2 = GlobalFrame::import_entry(&exported1, &heap1, &v2.program).unwrap();
    let exported_map = imported2.frame.export_globals(&imported2.objects).unwrap();
    assert_eq!(exported_map.get("entry.kept"), Some(&Value::Int(11)));
    assert_eq!(exported_map.get("lib_a.a_val"), Some(&Value::Int(10)));
    // Genuinely removed global from present `entry.hks` is omitted cleanly.
    assert!(!exported_map.contains_key("entry.obsolete"));
    // Absent library `lib_b` is preserved as dormant session data.
    assert_eq!(exported_map.get("lib_b.b_val"), Some(&Value::Int(20)));
    assert_eq!(
        imported2.frame.initialized_modules(),
        &BTreeSet::from(["lib_a".into()])
    );
    assert_eq!(imported2.dormant_modules, BTreeSet::from(["lib_b".into()]));

    // Re-export from v2 and bring `lib_b` back in v3!
    let exported2 = imported2
        .frame
        .export_entry(&v2.program, imported2.dormant_modules.clone())
        .unwrap();
    let v3 = compile(
        vec![
            ("lib_a.hks", Some("lib_a"), "global var a_val = 10"),
            ("lib_b.hks", Some("lib_b"), "global var b_val = 999"),
            (
                "entry.hks",
                None,
                r#"
let a = @lib_a
let b = @lib_b
global var kept = 0
kept + a.a_val + b.b_val
"#,
            ),
        ],
        &manifest,
    );
    let imported3 =
        GlobalFrame::import_entry(&exported2, &imported2.objects, &v3.program).unwrap();
    assert!(imported3.dormant_modules.is_empty());
    assert_eq!(
        imported3.frame.initialized_modules(),
        &BTreeSet::from(["lib_a".into(), "lib_b".into()])
    );
    let (result, _, _) = run_entry_with_globals(
        &v3,
        "entry.hks",
        imported3.frame,
        imported3.objects,
        &registry,
        &mut (),
    );
    // `lib_b.b_val` retained its dormant value (20), NOT reinitialized to 999!
    assert_eq!(result, Value::Int(41));
}

#[test]
fn incompatible_scalar_types_and_empty_containers_are_rejected() {
    let registry = NativeRegistry::<()>::new();
    let manifest = registry.manifest();

    // Int -> String
    let v1 = compile(
        vec![("entry.hks", None, "global var score: Int = 10")],
        &manifest,
    );
    let (_, frame1, heap1) = run_entry(&v1, "entry.hks", &registry, &mut ());
    let exported = frame1.export_entry(&v1.program, BTreeSet::new()).unwrap();

    let v2_str = compile(
        vec![("entry.hks", None, "global var score: String = \"ten\"")],
        &manifest,
    );
    let err = GlobalFrame::import_entry(&exported, &heap1, &v2_str.program).unwrap_err();
    assert!(matches!(
        err,
        EntryGlobalsError::IncompatibleType { ref name, .. } if name == "entry.score"
    ));
    assert!(!err.needs_wider_program());

    // Int -> Float
    let v2_float = compile(
        vec![("entry.hks", None, "global var score: Float = 10.0")],
        &manifest,
    );
    let err = GlobalFrame::import_entry(&exported, &heap1, &v2_float.program).unwrap_err();
    assert!(matches!(
        err,
        EntryGlobalsError::IncompatibleType { ref name, .. } if name == "entry.score"
    ));

    // Empty List<Int> -> List<String> (caught by declared schema even though list is empty!)
    let v1_list = compile(
        vec![("entry.hks", None, "global var items: List<Int> = []")],
        &manifest,
    );
    let (_, frame_list, heap_list) = run_entry(&v1_list, "entry.hks", &registry, &mut ());
    let exported_list = frame_list
        .export_entry(&v1_list.program, BTreeSet::new())
        .unwrap();
    let v2_list = compile(
        vec![("entry.hks", None, "global var items: List<String> = []")],
        &manifest,
    );
    let err = GlobalFrame::import_entry(&exported_list, &heap_list, &v2_list.program).unwrap_err();
    assert!(matches!(
        err,
        EntryGlobalsError::IncompatibleType { ref name, .. } if name == "entry.items"
    ));
}

#[test]
fn incompatible_mutability_is_rejected() {
    let registry = NativeRegistry::<()>::new();
    let manifest = registry.manifest();

    let v1 = compile(
        vec![("entry.hks", None, "global var mode = 1\nmode = 2")],
        &manifest,
    );
    let (_, frame1, heap1) = run_entry(&v1, "entry.hks", &registry, &mut ());
    let exported = frame1.export_entry(&v1.program, BTreeSet::new()).unwrap();

    let v2 = compile(vec![("entry.hks", None, "global let mode = 1")], &manifest);
    let err = GlobalFrame::import_entry(&exported, &heap1, &v2.program).unwrap_err();
    assert_eq!(
        err,
        EntryGlobalsError::IncompatibleMutability {
            name: "entry.mode".into(),
            previous_mutable: true,
            current_mutable: false,
        }
    );
}

#[test]
fn public_struct_compatible_transfers_and_incompatible_layouts_rejected() {
    let registry = NativeRegistry::<()>::new();
    let manifest = registry.manifest();

    let v1 = compile(
        vec![
            (
                "types.hks",
                Some("types"),
                "global type Hero = .{ hp: Int, name: String }",
            ),
            (
                "entry.hks",
                None,
                r#"
let .{ Hero } = @types
global var hero = Hero.{ hp: 100, name: "Aria" }
hero.hp = 85
"#,
            ),
        ],
        &manifest,
    );
    let (_, frame1, heap1) = run_entry(&v1, "entry.hks", &registry, &mut ());
    let exported = frame1.export_entry(&v1.program, BTreeSet::new()).unwrap();

    // Compatible v2: identical Hero layout, added extra global in entry.hks.
    let v2_ok = compile(
        vec![
            (
                "types.hks",
                Some("types"),
                "global type Hero = .{ hp: Int, name: String }",
            ),
            (
                "entry.hks",
                None,
                r#"
let .{ Hero } = @types
global var chapter = 2
global var hero = Hero.{ hp: 1, name: "Init" }
(hero.hp, hero.name, chapter)
"#,
            ),
        ],
        &manifest,
    );
    let imported = GlobalFrame::import_entry(&exported, &heap1, &v2_ok.program).unwrap();
    let (result, _, _) = run_entry_with_globals(
        &v2_ok,
        "entry.hks",
        imported.frame,
        imported.objects,
        &registry,
        &mut (),
    );
    assert_eq!(
        result,
        Value::Tuple(vec![
            Value::Int(85),
            Value::String("Aria".into()),
            Value::Int(2),
        ])
    );

    // Incompatible: added field `mp: Int`.
    let v2_added_field = compile(
        vec![
            (
                "types.hks",
                Some("types"),
                "global type Hero = .{ hp: Int, name: String, mp: Int }",
            ),
            (
                "entry.hks",
                None,
                r#"
let .{ Hero } = @types
global var hero = Hero.{ hp: 1, name: "Init", mp: 10 }
"#,
            ),
        ],
        &manifest,
    );
    let err = GlobalFrame::import_entry(&exported, &heap1, &v2_added_field.program).unwrap_err();
    assert!(matches!(err, EntryGlobalsError::IncompatibleLayout { .. }));

    // Incompatible: changed field type `hp: Float`.
    let v2_field_type = compile(
        vec![
            (
                "types.hks",
                Some("types"),
                "global type Hero = .{ hp: Float, name: String }",
            ),
            (
                "entry.hks",
                None,
                r#"
let .{ Hero } = @types
global var hero = Hero.{ hp: 1.0, name: "Init" }
"#,
            ),
        ],
        &manifest,
    );
    let err = GlobalFrame::import_entry(&exported, &heap1, &v2_field_type.program).unwrap_err();
    assert!(matches!(err, EntryGlobalsError::IncompatibleLayout { .. }));

    // Incompatible: struct hidden inside `Any` global when `Hero` layout drifts.
    let v1_any = compile(
        vec![
            (
                "types.hks",
                Some("types"),
                "global type Hero = .{ hp: Int, name: String }",
            ),
            (
                "entry.hks",
                None,
                r#"
let .{ Hero } = @types
global var boxed: Any = Hero.{ hp: 50, name: "Boxed" }
global fn inspect(h: Hero) -> Int { h.hp }
"#,
            ),
        ],
        &manifest,
    );
    let (_, frame_any, heap_any) = run_entry(&v1_any, "entry.hks", &registry, &mut ());
    let exported_any = frame_any
        .export_entry(&v1_any.program, BTreeSet::new())
        .unwrap();
    let v2_any_bad = compile(
        vec![
            (
                "types.hks",
                Some("types"),
                "global type Hero = .{ hp: Int, name: String, mp: Int }",
            ),
            (
                "entry.hks",
                None,
                r#"
let .{ Hero } = @types
global var boxed: Any = Hero.{ hp: 1, name: "Init", mp: 0 }
global fn inspect(h: Hero) -> Int { h.hp }
"#,
            ),
        ],
        &manifest,
    );
    let err =
        GlobalFrame::import_entry(&exported_any, &heap_any, &v2_any_bad.program).unwrap_err();
    assert!(matches!(err, EntryGlobalsError::IncompatibleLayout { .. }));
}

#[test]
fn private_nominal_owner_preserved_when_unchanged_and_rejected_when_changed() {
    let registry = NativeRegistry::<()>::new();
    let manifest = registry.manifest();

    let priv_lib = r#"
type Token = .{ secret: Int }
global var tok = Token.{ secret: 42 }
global fn read_secret() -> Int { tok.secret }
"#;
    let v1 = compile(
        vec![
            ("priv_lib.hks", Some("priv_lib"), priv_lib),
            (
                "entry.hks",
                None,
                "let .{ read_secret } = @priv_lib\nread_secret()",
            ),
        ],
        &manifest,
    );
    let (_, frame1, heap1) = run_entry(&v1, "entry.hks", &registry, &mut ());
    let exported = frame1.export_entry(&v1.program, BTreeSet::new()).unwrap();

    // Unchanged owner library, edited entry script: succeeds!
    let v2_ok = compile(
        vec![
            ("priv_lib.hks", Some("priv_lib"), priv_lib),
            (
                "entry.hks",
                None,
                "let .{ read_secret } = @priv_lib\nglobal var added = 1\nread_secret() + added",
            ),
        ],
        &manifest,
    );
    let imported = GlobalFrame::import_entry(&exported, &heap1, &v2_ok.program).unwrap();
    let (result, _, _) = run_entry_with_globals(
        &v2_ok,
        "entry.hks",
        imported.frame,
        imported.objects,
        &registry,
        &mut (),
    );
    assert_eq!(result, Value::Int(43));

    // Changed owner library code: rejects private nominal!
    let priv_lib_changed = r#"
type Token = .{ secret: Int }
global var tok = Token.{ secret: 42 }
global fn read_secret() -> Int { tok.secret + 1 }
"#;
    let v2_changed = compile(
        vec![
            ("priv_lib.hks", Some("priv_lib"), priv_lib_changed),
            (
                "entry.hks",
                None,
                "let .{ read_secret } = @priv_lib\nread_secret()",
            ),
        ],
        &manifest,
    );
    let err = GlobalFrame::import_entry(&exported, &heap1, &v2_changed.program).unwrap_err();
    assert!(matches!(
        err,
        EntryGlobalsError::IncompatiblePrivateNominal { .. }
    ));
    assert!(!err.needs_wider_program());

    // Narrow destination omitting `priv_lib`: requests widening!
    let v2_narrow = compile(vec![("entry.hks", None, "global var x = 1")], &manifest);
    let err = GlobalFrame::import_entry(&exported, &heap1, &v2_narrow.program).unwrap_err();
    assert!(err.needs_wider_program());
}

#[test]
fn retained_closure_and_function_owner_checks() {
    let registry = NativeRegistry::<()>::new();
    let manifest = registry.manifest();

    let cb_lib_v1 = r#"
global fn make_adder(base: Int) -> (Int) -> Int {
    { x: Int -> base + x }
}
global fn double(x: Int) -> Int { x * 2 }
"#;
    let v1 = compile(
        vec![
            ("cb_lib.hks", Some("cb_lib"), cb_lib_v1),
            (
                "entry.hks",
                None,
                r#"
let .{ make_adder, double } = @cb_lib
global var adder = make_adder(10)
global var fn_ref = double
"#,
            ),
        ],
        &manifest,
    );
    let (_, frame1, heap1) = run_entry(&v1, "entry.hks", &registry, &mut ());
    let exported = frame1.export_entry(&v1.program, BTreeSet::new()).unwrap();

    // Unchanged `cb_lib`, edited `entry.hks` (reordered + added global): succeeds and executes!
    let v2_ok = compile(
        vec![
            ("cb_lib.hks", Some("cb_lib"), cb_lib_v1),
            (
                "entry.hks",
                None,
                r#"
let .{ make_adder, double } = @cb_lib
global var extra = 3
global var fn_ref = double
global var adder = make_adder(0)
adder(5) + fn_ref(6) + extra
"#,
            ),
        ],
        &manifest,
    );
    let imported = GlobalFrame::import_entry(&exported, &heap1, &v2_ok.program).unwrap();
    let (result, _, _) = run_entry_with_globals(
        &v2_ok,
        "entry.hks",
        imported.frame,
        imported.objects,
        &registry,
        &mut (),
    );
    // adder(5) == 15 (captured base=10), fn_ref(6) == 12, extra == 3 => 30.
    assert_eq!(result, Value::Int(30));

    // Changed `cb_lib` code: MUST reject with IncompatibleCallableOwner (NOT NeedsWiderProgram).
    let cb_lib_v2 = r#"
global fn make_adder(base: Int) -> (Int) -> Int {
    { x: Int -> base + x + 1 }
}
global fn double(x: Int) -> Int { x * 2 }
"#;
    let v2_changed = compile(
        vec![
            ("cb_lib.hks", Some("cb_lib"), cb_lib_v2),
            (
                "entry.hks",
                None,
                r#"
let .{ make_adder, double } = @cb_lib
global var adder = make_adder(10)
global var fn_ref = double
"#,
            ),
        ],
        &manifest,
    );
    let err = GlobalFrame::import_entry(&exported, &heap1, &v2_changed.program).unwrap_err();
    assert_eq!(
        err,
        EntryGlobalsError::IncompatibleCallableOwner {
            module: "cb_lib".into()
        }
    );
    assert!(!err.needs_wider_program());

    // Narrow destination lacking `cb_lib` while entry's closures are dormant: requests wider program!
    let v2_narrow = compile(vec![("other.hks", None, "global var y = 1")], &manifest);
    let err = GlobalFrame::import_entry(&exported, &heap1, &v2_narrow.program).unwrap_err();
    assert!(err.needs_wider_program());
}

#[test]
fn removed_global_with_stale_closure_does_not_block_import() {
    let registry = NativeRegistry::<()>::new();
    let manifest = registry.manifest();

    let v1 = compile(
        vec![(
            "entry.hks",
            None,
            r#"
global var kept = 7
global var stale = { x: Int -> x + 1 }
kept = 77
"#,
        )],
        &manifest,
    );
    let (_, frame1, heap1) = run_entry(&v1, "entry.hks", &registry, &mut ());
    let exported = frame1.export_entry(&v1.program, BTreeSet::new()).unwrap();

    // v2 edits `entry.hks` and removes `stale`.
    let v2 = compile(
        vec![("entry.hks", None, "global var kept = 0\nkept")],
        &manifest,
    );
    let imported = GlobalFrame::import_entry(&exported, &heap1, &v2.program).unwrap();
    let (result, _, _) = run_entry_with_globals(
        &v2,
        "entry.hks",
        imported.frame,
        imported.objects,
        &registry,
        &mut (),
    );
    assert_eq!(result, Value::Int(77));
}

#[test]
fn initialized_module_safety_rules() {
    let mut registry = NativeRegistry::<usize>::new();
    registry
        .register_fn("ping", NativeEffect::Pure, |count: &mut usize| {
            *count += 1;
            Ok(())
        })
        .unwrap();
    let manifest = registry.manifest();

    let v1 = compile(
        vec![
            (
                "state.hks",
                Some("state"),
                r#"
global var a = 1
global var b = 2
global fn sum() -> Int { a + b }
"#,
            ),
            (
                "entry.hks",
                None,
                r#"
let s = @state
s.a = 10
s.b = 20
"#,
            ),
        ],
        &manifest,
    );
    let mut pings = 0usize;
    let (_, frame1, heap1) = run_entry(&v1, "entry.hks", &registry, &mut pings);
    assert!(frame1.initialized_modules().contains("state"));
    let exported = frame1.export_entry(&v1.program, BTreeSet::new()).unwrap();

    // Safe change: reorder globals and edit a function body in already-initialized `state`.
    let v2_reordered = compile(
        vec![
            (
                "state.hks",
                Some("state"),
                r#"
global var b = 999
global var a = 888
global fn sum() -> Int { a + b + 1 }
"#,
            ),
            ("entry.hks", None, "let .{ sum } = @state\nsum()"),
        ],
        &manifest,
    );
    let imported = GlobalFrame::import_entry(&exported, &heap1, &v2_reordered.program).unwrap();
    assert!(imported.frame.initialized_modules().contains("state"));
    let (result, _, _) = run_entry_with_globals(
        &v2_reordered,
        "entry.hks",
        imported.frame,
        imported.objects,
        &registry,
        &mut pings,
    );
    assert_eq!(result, Value::Int(31));

    // Unsafe: already-initialized `state` ADDS a new global `c` whose initializer would be skipped.
    let v2_added_global = compile(
        vec![
            (
                "state.hks",
                Some("state"),
                r#"
global var a = 1
global var b = 2
global var c = 3
global fn sum() -> Int { a + b + c }
"#,
            ),
            ("entry.hks", None, "let .{ sum } = @state\nsum()"),
        ],
        &manifest,
    );
    let err = GlobalFrame::import_entry(&exported, &heap1, &v2_added_global.program).unwrap_err();
    assert!(matches!(
        err,
        EntryGlobalsError::UnsafeModuleReinitialization { ref module, .. } if module == "state"
    ));

    // Unsafe: already-initialized `state` ADDS a new dependency `dep` that was NOT initialized.
    let v2_added_dep = compile(
        vec![
            ("dep.hks", Some("dep"), "global var offset = 5"),
            (
                "state.hks",
                Some("state"),
                r#"
let .{ offset } = @dep
global var a = 1
global var b = 2
global fn sum() -> Int { a + b + offset }
"#,
            ),
            ("entry.hks", None, "let .{ sum } = @state\nsum()"),
        ],
        &manifest,
    );
    let err = GlobalFrame::import_entry(&exported, &heap1, &v2_added_dep.program).unwrap_err();
    assert!(matches!(
        err,
        EntryGlobalsError::UnsafeModuleReinitialization { ref module, .. } if module == "state"
    ));

    // Unsafe: already-initialized `state` ADDS an unguarded top-level statement in its initializer.
    let v2_changed_init = compile(
        vec![
            (
                "state.hks",
                Some("state"),
                r#"
global var a = 1
global var b = 2
ping()
global fn sum() -> Int { a + b }
"#,
            ),
            ("entry.hks", None, "let .{ sum } = @state\nsum()"),
        ],
        &manifest,
    );
    let err = GlobalFrame::import_entry(&exported, &heap1, &v2_changed_init.program).unwrap_err();
    assert!(matches!(
        err,
        EntryGlobalsError::UnsafeModuleReinitialization { ref module, .. } if module == "state"
    ));
}

#[derive(Clone, Copy, crate::HksHandle)]
#[hks(name = "TestActor", handle_type = 1201)]
struct TestActor(u64);

#[derive(Clone, Copy, crate::HksHandle)]
#[hks(name = "TestProp", handle_type = 1202)]
struct TestProp(u64);

#[test]
fn native_handles_and_tasks_preserved_and_incompatible_handle_rejected() {
    let mut registry = NativeRegistry::<()>::new();
    registry
        .register_fn("make_actor", NativeEffect::Effect, |_: &mut ()| {
            Ok(TestActor(77))
        })
        .unwrap();
    registry
        .register_fn("make_prop", NativeEffect::Effect, |_: &mut ()| {
            Ok(TestProp(88))
        })
        .unwrap();
    let manifest = registry.manifest();

    let v1 = compile(
        vec![(
            "entry.hks",
            None,
            r#"
global var actor: TestActor = make_actor()
global var job: Task? = null
"#,
        )],
        &manifest,
    );
    let (_, mut frame1, mut heap1) = run_entry(&v1, "entry.hks", &registry, &mut ());
    frame1
        .set_global(
            "entry.job",
            Value::Optional(Some(Box::new(Value::Task(9)))),
            &mut heap1,
        )
        .unwrap();
    let exported = frame1.export_entry(&v1.program, BTreeSet::new()).unwrap();

    // Compatible v2 (reordered + added global): handle & task preserved cleanly!
    let v2_ok = compile(
        vec![(
            "entry.hks",
            None,
            r#"
global var added = 1
global var job: Task? = null
global var actor: TestActor = make_actor()
"#,
        )],
        &manifest,
    );
    let imported = GlobalFrame::import_entry(&exported, &heap1, &v2_ok.program).unwrap();
    assert_eq!(
        imported
            .frame
            .export_global("entry.actor", &imported.objects)
            .unwrap(),
        Some(Value::Handle {
            type_id: 1201,
            id: 77,
        })
    );
    assert_eq!(
        imported
            .frame
            .export_global("entry.job", &imported.objects)
            .unwrap(),
        Some(Value::Optional(Some(Box::new(Value::Task(9)))))
    );

    // Incompatible v2: `actor` changed from `TestActor` to `TestProp`.
    let v2_bad = compile(
        vec![(
            "entry.hks",
            None,
            r#"
global var actor: TestProp = make_prop()
global var job: Task? = null
"#,
        )],
        &manifest,
    );
    let err = GlobalFrame::import_entry(&exported, &heap1, &v2_bad.program).unwrap_err();
    assert!(matches!(
        err,
        EntryGlobalsError::IncompatibleType { ref name, .. } if name == "entry.actor"
    ));
}

#[test]
fn entry_globals_bhson_and_hson_roundtrip_and_tamper_rejection() {
    let registry = NativeRegistry::<()>::new();
    let manifest = registry.manifest();

    let v1 = compile(
        vec![
            (
                "types.hks",
                Some("types"),
                r#"
global type Stats = .{ hp: Int, mp: Int }
global enum Route { Good, Bad(Int) }
global fn make_adder(k: Int) -> (Int) -> Int { { x: Int -> x + k } }
"#,
            ),
            (
                "entry.hks",
                None,
                r#"
let .{ Stats, Route, make_adder } = @types
global var stats = Stats.{ hp: 10, mp: 5 }
global var alias = stats
global var route = Route.Bad(3)
global var cb = make_adder(4)
alias.hp = 25
"#,
            ),
        ],
        &manifest,
    );
    let (_, mut frame1, mut heap1) = run_entry(&v1, "entry.hks", &registry, &mut ());
    frame1.set_read_only_globals(BTreeSet::from(["entry.route".into()]));
    frame1.freeze_read_only(&mut heap1).unwrap();

    let exported = frame1
        .export_entry(&v1.program, BTreeSet::from(["dormant_lib".into()]))
        .unwrap();

    // BHSON roundtrip
    let bhson_bytes = crate::bhson::to_vec(&(&exported, &heap1)).unwrap();
    let (from_bhson, heap_bhson): (EntryGlobals, ObjectHeap) =
        crate::bhson::from_slice(&bhson_bytes).unwrap();
    assert_eq!(exported, from_bhson);
    assert_eq!(heap1, heap_bhson);

    // HSON roundtrip
    let hson_text = crate::hson::to_string(&exported).unwrap();
    let from_hson: EntryGlobals = crate::hson::from_str(&hson_text).unwrap();
    assert_eq!(exported, from_hson);

    // Import from BHSON-roundtripped baseline into v2 (reordered entry).
    let v2 = compile(
        vec![
            (
                "types.hks",
                Some("types"),
                r#"
global type Stats = .{ hp: Int, mp: Int }
global enum Route { Good, Bad(Int) }
global fn make_adder(k: Int) -> (Int) -> Int { { x: Int -> x + k } }
"#,
            ),
            (
                "entry.hks",
                None,
                r#"
let .{ Stats, Route, make_adder } = @types
global var cb = make_adder(0)
global var route = Route.Good
global var alias = Stats.{ hp: 0, mp: 0 }
global var stats = Stats.{ hp: 0, mp: 0 }
cb(stats.hp)
"#,
            ),
        ],
        &manifest,
    );
    let imported = GlobalFrame::import_entry(&from_bhson, &heap_bhson, &v2.program).unwrap();
    assert_eq!(
        imported.dormant_modules,
        BTreeSet::from(["dormant_lib".into()])
    );
    let route_slot = v2.program.globals.slot("entry.route").unwrap();
    assert!(imported.frame.is_read_only(route_slot));
    let (result, _, _) = run_entry_with_globals(
        &v2,
        "entry.hks",
        imported.frame,
        imported.objects,
        &registry,
        &mut (),
    );
    assert_eq!(result, Value::Int(29));

    // Tamper checks: every malformed mutation must be rejected cleanly.
    let mutations: &[fn(&mut EntryGlobals)] = &[
        |saved| {
            saved.slot_names.pop();
        },
        |saved| {
            saved.frame.layout = [0; 32];
        },
        |saved| {
            saved.frame.read_only.clear();
        },
        |saved| {
            saved.frame.extra_names.push("entry.stats".into());
            saved.frame.values.push(Value::Int(0));
        },
        |saved| {
            saved.dormant_modules.insert("types".into());
        },
        |saved| {
            saved.frame.values[0] = Value::Object(crate::ObjectId(999_999));
        },
    ];
    for mutate in mutations {
        let mut tampered = from_bhson.clone();
        mutate(&mut tampered);
        assert!(
            GlobalFrame::import_entry(&tampered, &heap_bhson, &v2.program).is_err(),
            "tampered entry globals must be rejected"
        );
    }
}

#[test]
fn entry_globals_export_rejects_mismatched_layout_or_active_dormant_overlap() {
    let manifest = empty_manifest();
    let v1 = compile(
        vec![
            ("lib_a.hks", Some("lib_a"), "global var x = 1"),
            ("entry.hks", None, "let _ = @lib_a"),
        ],
        &manifest,
    );
    let frame = GlobalFrame::new(v1.program.globals.clone());
    // Active/linked module cannot be marked dormant.
    assert!(matches!(
        frame.export_entry(&v1.program, BTreeSet::from(["lib_a".into()])),
        Err(EntryGlobalsError::InvalidSnapshot(_))
    ));
    // Frame with different layout cannot be exported against v1.
    let other_layout = Arc::new(GlobalLayout::from_names(["other".into()]));
    let wrong_frame = GlobalFrame::new(other_layout);
    assert!(matches!(
        wrong_frame.export_entry(&v1.program, BTreeSet::new()),
        Err(EntryGlobalsError::InvalidSnapshot(_))
    ));
}

#[test]
fn dormant_module_retains_mutability_type_and_init_hash_across_reexport() {
    let mut registry = NativeRegistry::<usize>::new();
    registry
        .register_fn("bump", crate::NativeEffect::Effect, |count: &mut usize| {
            *count += 1;
            Ok(*count as i64)
        })
        .unwrap();
    let manifest = registry.manifest();

    let v1 = compile(
        vec![
            ("lib_a.hks", Some("lib_a"), "global var a_val = 10"),
            ("lib_b.hks", Some("lib_b"), "global var b_val = 20"),
            (
                "entry.hks",
                None,
                r#"
let a = @lib_a
let b = @lib_b
global var kept = a.a_val + b.b_val
"#,
            ),
        ],
        &manifest,
    );
    let mut count = 0usize;
    let (_, frame1, heap1) = run_entry(&v1, "entry.hks", &registry, &mut count);
    let exported1 = frame1.export_entry(&v1.program, BTreeSet::new()).unwrap();

    // Narrow closure to omit `lib_b` (so `lib_b` becomes dormant).
    let v2 = compile(
        vec![
            ("lib_a.hks", Some("lib_a"), "global var a_val = 10"),
            (
                "entry.hks",
                None,
                r#"
let a = @lib_a
global var kept = 0
kept + a.a_val
"#,
            ),
        ],
        &manifest,
    );
    let imported2 = GlobalFrame::import_entry(&exported1, &heap1, &v2.program).unwrap();
    assert_eq!(imported2.dormant_modules, BTreeSet::from(["lib_b".into()]));

    // 1. Direct re-export after narrowing import.
    let exported_direct = imported2
        .frame
        .export_entry(&v2.program, imported2.dormant_modules.clone())
        .unwrap();

    // 2. Snapshot + BHSON roundtrip + restore -> re-export.
    let snap_bytes = crate::bhson::to_vec(&imported2.frame.snapshot()).unwrap();
    let restored_snap: crate::GlobalFrameSnapshot = crate::bhson::from_slice(&snap_bytes).unwrap();
    let restored_frame =
        GlobalFrame::restore(v2.program.globals.clone(), restored_snap, &imported2.objects)
            .unwrap();
    let exported_after_restore = restored_frame
        .export_entry(&v2.program, imported2.dormant_modules.clone())
        .unwrap();

    // 3. Normal `transfer_to` narrowing -> re-export.
    let (transferred_frame, transferred_heap) = frame1
        .transfer_to(&heap1, &v1.program, &v2.program)
        .unwrap();
    let exported_after_transfer = transferred_frame
        .export_entry(&v2.program, BTreeSet::from(["lib_b".into()]))
        .unwrap();

    let v3_mut_changed = compile(
        vec![
            ("lib_a.hks", Some("lib_a"), "global var a_val = 10"),
            ("lib_b.hks", Some("lib_b"), "global let b_val = 20"),
            (
                "entry.hks",
                None,
                "let a = @lib_a\nlet b = @lib_b\nglobal var kept = 0\nkept + a.a_val + b.b_val",
            ),
        ],
        &manifest,
    );
    let v3_type_changed = compile(
        vec![
            ("lib_a.hks", Some("lib_a"), "global var a_val = 10"),
            ("lib_b.hks", Some("lib_b"), "global var b_val = \"twenty\""),
            (
                "entry.hks",
                None,
                "let a = @lib_a\nlet _ = @lib_b\nglobal var kept = 0\nkept + a.a_val",
            ),
        ],
        &manifest,
    );
    let v3_init_side_effect = compile(
        vec![
            ("lib_a.hks", Some("lib_a"), "global var a_val = 10"),
            (
                "lib_b.hks",
                Some("lib_b"),
                "global var b_val = 20\nlet _ = bump()",
            ),
            (
                "entry.hks",
                None,
                "let a = @lib_a\nlet b = @lib_b\nglobal var kept = 0\nkept + a.a_val + b.b_val",
            ),
        ],
        &manifest,
    );

    // Live jumps must enforce the same checks without an explicit re-export.
    let transfer = |project: &CompiledProject| {
        imported2.frame.transfer_to(&imported2.objects, &v2.program, &project.program)
    };
    for changed in [&v3_type_changed, &v3_mut_changed, &v3_init_side_effect] {
        assert!(matches!(transfer(changed), Err(VmError::InvalidSnapshot(_))));
    }
    let (reactivated, objects) = transfer(&v1).unwrap();
    assert_eq!(
        reactivated.export_globals(&objects).unwrap().get("lib_b.b_val"),
        Some(&Value::Int(20))
    );
    assert!(reactivated.initialized_modules().contains("lib_b"));

    for (label, exported, heap) in [
        ("direct re-export", &exported_direct, &imported2.objects),
        (
            "snapshot/restore re-export",
            &exported_after_restore,
            &imported2.objects,
        ),
        (
            "transfer_to re-export",
            &exported_after_transfer,
            &transferred_heap,
        ),
    ] {
        let err = GlobalFrame::import_entry(exported, heap, &v3_mut_changed.program).unwrap_err();
        assert_eq!(
            err,
            EntryGlobalsError::IncompatibleMutability {
                name: "lib_b.b_val".into(),
                previous_mutable: true,
                current_mutable: false,
            },
            "{label}: var->let mutation on reactivated dormant module must be rejected"
        );

        let err = GlobalFrame::import_entry(exported, heap, &v3_type_changed.program).unwrap_err();
        assert!(
            matches!(err, EntryGlobalsError::IncompatibleType { ref name, .. } if name == "lib_b.b_val"),
            "{label}: declared-type change on reactivated dormant module must be rejected, got {err:?}"
        );

        let err =
            GlobalFrame::import_entry(exported, heap, &v3_init_side_effect.program).unwrap_err();
        assert!(
            matches!(
                err,
                EntryGlobalsError::UnsafeModuleReinitialization { ref module, .. }
                    if module == "lib_b"
            ),
            "{label}: added unguarded initializer side effect on reactivated dormant module must be rejected, got {err:?}"
        );
    }

    // A dormant library that ALREADY had an unguarded side effect in v1 may
    // reactivate cleanly only when its initializer bytecode is unchanged.
    let v1_side = compile(
        vec![
            ("lib_a.hks", Some("lib_a"), "global var a_val = 10"),
            (
                "lib_b.hks",
                Some("lib_b"),
                "global var b_val = 20\nlet _ = bump()",
            ),
            (
                "entry.hks",
                None,
                "let a = @lib_a\nlet b = @lib_b\nglobal var kept = a.a_val + b.b_val",
            ),
        ],
        &manifest,
    );
    let mut side_count = 0usize;
    let (_, side_frame1, side_heap1) = run_entry(&v1_side, "entry.hks", &registry, &mut side_count);
    assert_eq!(side_count, 1);
    let side_exported1 = side_frame1
        .export_entry(&v1_side.program, BTreeSet::new())
        .unwrap();
    let side_imported2 = GlobalFrame::import_entry(&side_exported1, &side_heap1, &v2.program)
        .unwrap();
    let side_exported2 = side_imported2
        .frame
        .export_entry(&v2.program, side_imported2.dormant_modules.clone())
        .unwrap();
    // Unchanged initializer succeeds on reactivation.
    let side_imported3 =
        GlobalFrame::import_entry(&side_exported2, &side_imported2.objects, &v3_init_side_effect.program)
            .unwrap();
    assert!(side_imported3.dormant_modules.is_empty());
    // Modified unguarded initializer is rejected.
    let v3_side_changed = compile(
        vec![
            ("lib_a.hks", Some("lib_a"), "global var a_val = 10"),
            (
                "lib_b.hks",
                Some("lib_b"),
                "global var b_val = 20\nlet _ = bump()\nlet _ = bump()",
            ),
            (
                "entry.hks",
                None,
                "let a = @lib_a\nlet b = @lib_b\nglobal var kept = 0\nkept + a.a_val + b.b_val",
            ),
        ],
        &manifest,
    );
    let err = GlobalFrame::import_entry(
        &side_exported2,
        &side_imported2.objects,
        &v3_side_changed.program,
    )
    .unwrap_err();
    assert!(matches!(
        err,
        EntryGlobalsError::UnsafeModuleReinitialization { ref module, .. } if module == "lib_b"
    ));
}

#[test]
fn erased_nominal_layout_drift_through_any_is_rejected() {
    let registry = NativeRegistry::<()>::new();
    let manifest = registry.manifest();

    // `Hero` does NOT appear in any global declaration or function/region
    // signature: it is instantiated and immediately erased into `Any`.
    let v1 = compile(
        vec![
            (
                "types.hks",
                Some("types"),
                "global struct Hero { hp: Int }",
            ),
            (
                "entry.hks",
                None,
                r#"
let .{ Hero } = @types
fn erase(v: Any) -> Any { v }
global var boxed: Any = erase(Hero.{ hp: 10 })
"#,
            ),
        ],
        &manifest,
    );
    let (_, frame1, heap1) = run_entry(&v1, "entry.hks", &registry, &mut ());
    let exported = frame1.export_entry(&v1.program, BTreeSet::new()).unwrap();

    // Compatible destination (even without constructing `Hero` in entry.hks) succeeds.
    let v2_ok = compile(
        vec![
            (
                "types.hks",
                Some("types"),
                "global struct Hero { hp: Int }",
            ),
            (
                "entry.hks",
                None,
                r#"
let .{ Hero } = @types
fn erase(v: Any) -> Any { v }
global var boxed: Any = erase(0)
(boxed as! Hero).hp
"#,
            ),
        ],
        &manifest,
    );
    let imported = GlobalFrame::import_entry(&exported, &heap1, &v2_ok.program).unwrap();
    let (result, _, _) = run_entry_with_globals(
        &v2_ok,
        "entry.hks",
        imported.frame,
        imported.objects,
        &registry,
        &mut (),
    );
    assert_eq!(result, Value::Int(10));

    // Modified struct `Hero { hp: Int, mp: Int }` MUST be rejected with
    // `IncompatibleLayout`, even when `v2` does not construct `Hero`.
    let v2_drifted = compile(
        vec![
            (
                "types.hks",
                Some("types"),
                "global struct Hero { hp: Int, mp: Int }",
            ),
            (
                "entry.hks",
                None,
                r#"
let .{ Hero } = @types
fn erase(v: Any) -> Any { v }
global var boxed: Any = erase(0)
"#,
            ),
        ],
        &manifest,
    );
    let err = GlobalFrame::import_entry(&exported, &heap1, &v2_drifted.program).unwrap_err();
    assert!(
        matches!(err, EntryGlobalsError::IncompatibleLayout { ref name, .. } if name == "types.Hero"),
        "expected IncompatibleLayout for types.Hero, got {err:?}"
    );

    // Stripped nominal_types schema must NOT silently succeed on `None`.
    let mut missing_schema = exported.clone();
    missing_schema.schema.nominal_types.clear();
    let err = GlobalFrame::import_entry(&missing_schema, &heap1, &v2_ok.program).unwrap_err();
    assert!(
        matches!(err, EntryGlobalsError::IncompatibleLayout { .. }),
        "missing saved nominal schema must fail with IncompatibleLayout, got {err:?}"
    );

    // Also verify erased enum layout drift through `Any`.
    let v1_enum = compile(
        vec![
            (
                "types.hks",
                Some("types"),
                "global enum Mode { Idle, Active(Int) }",
            ),
            (
                "entry.hks",
                None,
                r#"
let .{ Mode } = @types
fn erase(v: Any) -> Any { v }
global var boxed: Any = erase(Mode.Active(7))
"#,
            ),
        ],
        &manifest,
    );
    let (_, enum_frame1, enum_heap1) = run_entry(&v1_enum, "entry.hks", &registry, &mut ());
    let exported_enum = enum_frame1
        .export_entry(&v1_enum.program, BTreeSet::new())
        .unwrap();
    let v2_enum_drifted = compile(
        vec![
            (
                "types.hks",
                Some("types"),
                "global enum Mode { Idle, Active(String) }",
            ),
            (
                "entry.hks",
                None,
                r#"
let .{ Mode } = @types
fn erase(v: Any) -> Any { v }
global var boxed: Any = erase(0)
"#,
            ),
        ],
        &manifest,
    );
    let err =
        GlobalFrame::import_entry(&exported_enum, &enum_heap1, &v2_enum_drifted.program)
            .unwrap_err();
    assert!(
        matches!(err, EntryGlobalsError::IncompatibleLayout { ref name, .. } if name == "types.Mode"),
        "expected IncompatibleLayout for types.Mode, got {err:?}"
    );

    // Also verify erased generic struct layout drift through `Any`.
    let v1_generic = compile(
        vec![
            (
                "types.hks",
                Some("types"),
                "global type Holder<T> = .{ item: T }",
            ),
            (
                "entry.hks",
                None,
                r#"
let .{ Holder } = @types
fn erase(v: Any) -> Any { v }
let h: Holder<Int> = .{ item: 42 }
global var boxed: Any = erase(h)
"#,
            ),
        ],
        &manifest,
    );
    let (_, gen_frame1, gen_heap1) = run_entry(&v1_generic, "entry.hks", &registry, &mut ());
    let exported_gen = gen_frame1
        .export_entry(&v1_generic.program, BTreeSet::new())
        .unwrap();
    let v2_gen_ok = compile(
        vec![
            (
                "types.hks",
                Some("types"),
                "global type Holder<T> = .{ item: T }",
            ),
            (
                "entry.hks",
                None,
                "let .{ Holder } = @types\nfn erase(v: Any) -> Any { v }\nglobal var boxed: Any = erase(0)",
            ),
        ],
        &manifest,
    );
    GlobalFrame::import_entry(&exported_gen, &gen_heap1, &v2_gen_ok.program).unwrap();

    let v2_gen_drifted = compile(
        vec![
            (
                "types.hks",
                Some("types"),
                "global type Holder<T> = .{ item: T, tag: Int }",
            ),
            (
                "entry.hks",
                None,
                "let .{ Holder } = @types\nfn erase(v: Any) -> Any { v }\nglobal var boxed: Any = erase(0)",
            ),
        ],
        &manifest,
    );
    let err =
        GlobalFrame::import_entry(&exported_gen, &gen_heap1, &v2_gen_drifted.program).unwrap_err();
    assert!(
        matches!(err, EntryGlobalsError::IncompatibleLayout { ref name, .. } if name == "types.Holder"),
        "expected IncompatibleLayout for types.Holder, got {err:?}"
    );

    // Also verify single-script public struct erased into `Any`.
    let v1_single = compile(
        vec![(
            "entry.hks",
            None,
            r#"
global struct Solo { hp: Int }
fn erase(v: Any) -> Any { v }
global var boxed: Any = erase(Solo.{ hp: 10 })
"#,
        )],
        &manifest,
    );
    let (_, solo_frame1, solo_heap1) = run_entry(&v1_single, "entry.hks", &registry, &mut ());
    let exported_solo = solo_frame1
        .export_entry(&v1_single.program, BTreeSet::new())
        .unwrap();
    let v2_solo_drifted = compile(
        vec![(
            "entry.hks",
            None,
            r#"
global struct Solo { hp: Int, mp: Int }
fn erase(v: Any) -> Any { v }
global var boxed: Any = erase(0)
"#,
        )],
        &manifest,
    );
    let err =
        GlobalFrame::import_entry(&exported_solo, &solo_heap1, &v2_solo_drifted.program)
            .unwrap_err();
    assert!(
        matches!(err, EntryGlobalsError::IncompatibleLayout { ref name, .. } if name == "entry.Solo"),
        "expected IncompatibleLayout for entry.Solo, got {err:?}"
    );
}

#[test]
fn generic_template_precedes_earlier_modules_concrete_field() {
    let registry = NativeRegistry::<()>::new();
    let manifest = registry.manifest();
    let project = |holder, initializer: &str| {
        let entry = format!(
            r#"
let .{{ Holder }} = @types
type Wrapper = .{{ h: Holder<Int> }}
fn erase(v: Any) -> Any {{ v }}
{initializer}
"#
        );
        compile(
            vec![
                ("entry.hks", None, &entry),
                ("types.hks", Some("types"), holder),
            ],
            &manifest,
        )
    };
    let template = "global type Holder<T> = .{ item: T }";
    let original = project(
        template,
        r#"let h: Holder<String> = .{ item: "hello" }
global var boxed: Any = erase(h)"#,
    );
    let (_, frame, heap) = run_entry(&original, "entry.hks", &registry, &mut ());
    let saved = frame.export_entry(&original.program, BTreeSet::new()).unwrap();
    let initializer = "global var boxed: Any = erase(0)";
    let compatible = project(template, initializer);
    GlobalFrame::import_entry(&saved, &heap, &compatible.program).unwrap();

    let changed = project("global type Holder<T> = .{ item: Int }", initializer);
    let error = GlobalFrame::import_entry(&saved, &heap, &changed.program).unwrap_err();
    assert!(
        matches!(&error, EntryGlobalsError::IncompatibleLayout { name, .. } if name == "types.Holder"),
        "{error:?}"
    );
}

#[test]
fn generic_alias_preserves_canonical_schema_on_import_and_reactivation() {
    let registry = NativeRegistry::<()>::new();
    let manifest = registry.manifest();
    let project = |holder, initializer: &str, with_library: bool| {
        let library = if with_library {
            "let lib = @lib\nlet count = lib.counter"
        } else {
            ""
        };
        let entry = format!(
            r#"
let .{{ Holder }} = @types
{library}
type Alias<U> = Holder<List<U>>
fn erase(v: Any) -> Any {{ v }}
{initializer}
"#
        );
        let mut sources = vec![
            ("entry.hks", None, entry.as_str()),
            ("types.hks", Some("types"), holder),
        ];
        if with_library {
            sources.push(("lib.hks", Some("lib"), "global var counter = 42"));
        }
        compile(sources, &manifest)
    };
    let template = "global type Holder<T> = .{ item: T }";
    let initializer = r#"let h: Holder<String> = .{ item: "hello" }
global var boxed: Any = erase(h)"#;
    let original = project(template, initializer, true);
    let (_, frame, heap) = run_entry(&original, "entry.hks", &registry, &mut ());
    let saved = frame.export_entry(&original.program, BTreeSet::new()).unwrap();
    GlobalFrame::import_entry(&saved, &heap, &original.program).unwrap();

    let narrow = project(template, initializer, false);
    let (dormant, objects) = frame
        .transfer_to(&heap, &original.program, &narrow.program)
        .unwrap();
    let (reactivated, _) = dormant
        .transfer_to(&objects, &narrow.program, &original.program)
        .unwrap();
    assert!(reactivated.initialized_modules().contains("lib"));

    let changed = project(
        "global type Holder<T> = .{ item: Int }",
        "global var boxed: Any = erase(0)",
        true,
    );
    let error = GlobalFrame::import_entry(&saved, &heap, &changed.program).unwrap_err();
    assert!(
        matches!(&error, EntryGlobalsError::IncompatibleLayout { name, .. } if name == "types.Holder"),
        "{error:?}"
    );
}
