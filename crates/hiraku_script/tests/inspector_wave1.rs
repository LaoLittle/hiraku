use std::collections::BTreeMap;

use hiraku_script::{
    AuthoringFloat, BuiltinCall, BuiltinId, BuiltinManifest, ConstValue, FunctionSignature,
    HirArena, LinkedVm, LinkedVmEvent, NativeAuthoringMeta, NativeEffect, NativeParamAuthoringMeta,
    ScriptDuration, ScriptSource, ScriptType, Value, bhson, compile_project, compile_with_manifest,
    format::{FormatOptions, format_source},
    hks_define, hks_module, hson, lower_to_hir,
    native::{HksScriptType, NativeError, NativeRegistry},
    parse_program,
    project::{ProjectMetadata, resolve_project_metadata},
    Vm, VmEvent,
};

fn empty_manifest() -> BuiltinManifest {
    BuiltinManifest::new(Vec::<(String, BuiltinId)>::new())
}

fn eval_standalone_globals(source: &str, manifest: &BuiltinManifest) -> BTreeMap<String, Value> {
    let program = parse_program(source).expect("source should parse");
    let code = compile_with_manifest(&program, 0, manifest).expect("source should compile");
    let names: Vec<String> = code
        .global_declarations
        .iter()
        .filter_map(|g| code.symbols.resolve(g.name).map(str::to_owned))
        .collect();
    let mut vm = Vm::new(code).expect("vm init");
    loop {
        match vm.step().expect("vm step") {
            Some(VmEvent::Completed(_)) => break,
            Some(VmEvent::Statement(_)) => {}
            Some(other) => panic!("unexpected standalone VM event: {other:?}"),
            None => {}
        }
    }
    names
        .into_iter()
        .filter_map(|name| vm.global(&name).map(|v| (name, v)))
        .collect()
}

fn compile_error_messages(source: &str, manifest: &BuiltinManifest) -> Vec<String> {
    compile_errors_with_spans(source, manifest)
        .into_iter()
        .map(|(msg, _)| msg)
        .collect()
}

fn compile_errors_with_spans(
    source: &str,
    manifest: &BuiltinManifest,
) -> Vec<(String, Option<hiraku_script::Span>)> {
    let program = match parse_program(source) {
        Ok(p) => p,
        Err(errs) => return errs.into_iter().map(|e| (e.message, Some(e.span))).collect(),
    };
    match compile_with_manifest(&program, 0, manifest) {
        Ok(_) => panic!("expected compile error for:\n{source}"),
        Err(errs) => errs.into_iter().map(|e| (e.message, e.span)).collect(),
    }
}

#[test]
fn ordered_labeled_calls_and_dynamic_callable_label_rejection() {
    let manifest = empty_manifest();
    let globals = eval_standalone_globals(
        r#"
        fn subtract(a: Int, b: Int) -> Int {
            a - b
        }

        extend Int {
            fn clampRange(self, lo: Int, hi: Int) -> Int {
                if self < lo { lo } else if self > hi { hi } else { self }
            }
        }

        fn pair<T, U>(first: T, second: U) -> (T, U) {
            (first, second)
        }

        global let r1 = subtract(5, 2)
        global let r2 = subtract(a: 5, b: 2)
        global let r3 = subtract(5, b: 2)
        global let r4 = (15).clampRange(lo: 0, hi: 10)
        global let r5 = pair(first: "ok", second: 99)

        let fnRef = subtract
        global let r6 = fnRef(9, 4)
        "#,
        &manifest,
    );

    assert_eq!(globals["r1"], Value::Int(3));
    assert_eq!(globals["r2"], Value::Int(3));
    assert_eq!(globals["r3"], Value::Int(3));
    assert_eq!(globals["r4"], Value::Int(10));
    assert_eq!(
        globals["r5"],
        Value::Tuple(vec![Value::String("ok".into()), Value::Int(99)])
    );
    assert_eq!(globals["r6"], Value::Int(5));

    // Rejected: out-of-order labeled arguments `subtract(b: 2, a: 5)` — exact diagnostic byte span on `a`!
    let src_ooo2 = "fn subtract(a: Int, b: Int) -> Int { a - b }\nlet x = subtract(b: 2, a: 5)";
    let err_ooo2 = compile_errors_with_spans(src_ooo2, &manifest);
    let (_, span_ooo2) = err_ooo2
        .iter()
        .find(|(m, _)| m.contains("out of declaration order"))
        .unwrap_or_else(|| panic!("expected out-of-order label error, got: {err_ooo2:?}"));
    let sp = span_ooo2.expect("exact span on out-of-order label");
    assert_eq!(&src_ooo2[sp.start..sp.end], "a");
    assert_eq!(sp.start, src_ooo2.rfind("a: 5").unwrap());

    // Rejected: positional after labeled `foo(b: 8, 1)` — exact diagnostic byte span on `1`!
    let src_pos_after = "fn foo(a: Int, b: Int) -> Int { a + b }\nlet x = foo(b: 8, 1)";
    let err_pos_after = compile_errors_with_spans(src_pos_after, &manifest);
    let (_, span_pos_after) = err_pos_after
        .iter()
        .find(|(m, _)| m.contains("positional argument cannot follow a labeled argument"))
        .unwrap_or_else(|| {
            panic!("expected positional-after-labeled error, got: {err_pos_after:?}")
        });
    let sp = span_pos_after.expect("exact span on positional-after-labeled arg");
    assert_eq!(&src_pos_after[sp.start..sp.end], "1");
    assert_eq!(sp.start, src_pos_after.rfind('1').unwrap());

    // Rejected: 3-param out-of-order `foo(1, c: 9, b: 8)` — exact diagnostic byte span on `b`!
    let src_ooo3 = "fn foo(a: Int, b: Int, c: Int) -> Int { a + b + c }\nlet x = foo(1, c: 9, b: 8)";
    let err_ooo3 = compile_errors_with_spans(src_ooo3, &manifest);
    let (_, span_ooo3) = err_ooo3
        .iter()
        .find(|(m, _)| m.contains("out of declaration order"))
        .unwrap_or_else(|| panic!("expected out-of-order label error, got: {err_ooo3:?}"));
    let sp = span_ooo3.expect("exact span on out-of-order label `b`");
    assert_eq!(&src_ooo3[sp.start..sp.end], "b");
    assert_eq!(sp.start, src_ooo3.rfind("b: 8").unwrap());

    // Rejected: unknown label — exact diagnostic byte span on `unknown`!
    let src_unk = "fn foo(a: Int, b: Int) -> Int { a + b }\nlet x = foo(1, unknown: 2)";
    let err_unk = compile_errors_with_spans(src_unk, &manifest);
    let (_, span_unk) = err_unk
        .iter()
        .find(|(m, _)| m.contains("unknown argument label `unknown`"))
        .unwrap_or_else(|| panic!("expected unknown label error, got: {err_unk:?}"));
    let sp = span_unk.expect("exact span on unknown label");
    assert_eq!(&src_unk[sp.start..sp.end], "unknown");
    assert_eq!(sp.start, src_unk.rfind("unknown: 2").unwrap());

    // Rejected: duplicate label (`foo(a: 1, a: 2)` AND `foo(a: 1, b: 2, a: 3)`) vs positional-then-same-label!
    let src_dup = "fn foo(a: Int, b: Int = 2) -> Int { a + b }\nlet x = foo(a: 1, a: 2)";
    let err_dup = compile_errors_with_spans(src_dup, &manifest);
    let (msg_dup, span_dup) = err_dup
        .iter()
        .find(|(m, _)| m.contains("duplicate argument for parameter `a`"))
        .unwrap_or_else(|| panic!("expected duplicate label error, got: {err_dup:?}"));
    assert!(!msg_dup.contains("positional"));
    let sp = span_dup.expect("exact span on duplicate label `a`");
    assert_eq!(&src_dup[sp.start..sp.end], "a");
    assert_eq!(sp.start, src_dup.rfind("a: 2").unwrap());

    // §7 P2: `foo(a: 1, b: 2, a: 3)` must report duplicate label `a`, NEVER claiming `a` was positional!
    let src_dup3 =
        "fn foo(a: Int, b: Int, c: Int = 0) -> Int { a + b + c }\nlet x = foo(a: 1, b: 2, a: 3)";
    let err_dup3 = compile_errors_with_spans(src_dup3, &manifest);
    let (msg_dup3, span_dup3) = err_dup3
        .iter()
        .find(|(m, _)| m.contains("duplicate argument for parameter `a`"))
        .unwrap_or_else(|| {
            panic!("expected duplicate label `a` (not positional!), got: {err_dup3:?}")
        });
    assert!(
        !msg_dup3.contains("positional"),
        "labeled `a` followed by `b` and duplicate `a` must not claim positional binding: {msg_dup3}"
    );
    let sp = span_dup3.expect("exact span on second `a` in foo(a: 1, b: 2, a: 3)");
    assert_eq!(&src_dup3[sp.start..sp.end], "a");
    assert_eq!(sp.start, src_dup3.rfind("a: 3").unwrap());

    let src_pos_dup = "fn foo(a: Int, b: Int = 2) -> Int { a + b }\nlet x = foo(1, a: 2)";
    let err_pos_dup = compile_errors_with_spans(src_pos_dup, &manifest);
    let (_, span_pos_dup) = err_pos_dup
        .iter()
        .find(|(m, _)| m.contains("already bound by a preceding positional argument"))
        .unwrap_or_else(|| {
            panic!("expected already-bound-positionally error, got: {err_pos_dup:?}")
        });
    let sp = span_pos_dup.expect("exact span on positional-then-labeled `a`");
    assert_eq!(&src_pos_dup[sp.start..sp.end], "a");
    assert_eq!(sp.start, src_pos_dup.rfind("a: 2").unwrap());

    // Rejected: dynamic callable value does not carry parameter labels (`let f = subtract; f(a: 5, b: 2)`)
    let err_dyn = compile_error_messages(
        "fn subtract(a: Int, b: Int) -> Int { a - b }\nlet f = subtract\nlet x = f(a: 5, b: 2)",
        &manifest,
    );
    assert!(
        err_dyn
            .iter()
            .any(|m| m.contains("not supported when calling a dynamic function value")),
        "expected dynamic callable label rejection, got: {err_dyn:?}"
    );

    // Rejected: erased `Function` value also rejects labels
    let err_erased = compile_error_messages(
        "fn run(cb: Function) { cb(b: 3) }",
        &manifest,
    );
    assert!(
        err_erased
            .iter()
            .any(|m| m.contains("not supported when calling a dynamic function value")),
        "expected erased Function label rejection, got: {err_erased:?}"
    );

    // Rejected: tuple enum variant constructor rejects labeled arguments
    let err_variant = compile_error_messages(
        "enum Pair { two(Int, Int) }\nlet p = Pair.two(first: 1, second: 2)",
        &manifest,
    );
    assert!(
        err_variant
            .iter()
            .any(|m| m.contains("does not accept labeled arguments")),
        "expected enum variant label rejection, got: {err_variant:?}"
    );
}

#[test]
fn constant_default_parameters_selective_omission_contextual_enums_and_trailing_blocks() {
    let manifest = empty_manifest();
    let globals = eval_standalone_globals(
        r#"
        enum Easing {
            linear,
            easeIn,
            easeOut,
        }

        fn foo(a: Int, b: Int = 20, c: Int = 300) -> Int {
            a + b + c
        }

        fn allConsts(
            i: Int = -5,
            f: Float = 2,
            p: Float = 0.25,
            d: Duration = 250ms,
            flag: Bool = true,
            name: String = "hero",
            opt: String? = null,
            easing: Easing = .linear,
        ) -> String {
            let e = when (easing) {
                .linear -> "L",
                .easeIn -> "I",
                .easeOut -> "O",
            }
            let o = opt ?: "none"
            i.toString() + ":" + f.toString() + ":" + p.toString() + ":" + flag.toString() + ":" + name + ":" + o + ":" + e
        }

        fn tupleAndPercentConsts(
            pct: Float = 25.0,
            tup: (Int, String) = (7, "ok"),
        ) -> (Int, String) {
            tup
        }

        fn scoped(tag: String = "default", mult: Int = 10, body: () -> Int) -> String {
            tag + "=" + (body() * mult).toString()
        }

        global var logBuf: String = ""
        struct OptionBuilder {
            text: String,
            enabled: Bool,
        }
        extend OptionBuilder: Callable<(() -> Unit,)> {
            type Output = Unit
            fn call(self, args: (() -> Unit,)) -> Self.Output {
                let (action,) = args
                if self.enabled {
                    logBuf = logBuf + "[" + self.text + "]"
                    action()
                } else {
                    logBuf = logBuf + "(skip:" + self.text + ")"
                }
            }
        }
        fn option(text: String, enabled: Bool = true) -> OptionBuilder {
            OptionBuilder.{ text: text, enabled: enabled }
        }

        fn waitFor(dur: Duration = 350ms) -> Duration {
            dur
        }

        global let skipMiddle = foo(1, c: 9)
        global let skipBoth = foo(4)
        global let allDefaults = allConsts()
        // Contextual enum shorthand `.easeOut` inferred BEFORE lowering via `BoundCall`!
        global let contextualEnum = allConsts(i: 3, opt: "set", easing: .easeOut)
        global let tupleDefault = tupleAndPercentConsts()
        global let durationDefault: Duration = waitFor()

        global let blockAllDefault = scoped { 4 }
        global let blockPositional = scoped("custom") { 4 }
        global let blockLabeledSkip = scoped(mult: 3) { 7 }

        option("Yes") {
            logBuf = logBuf + "!"
        }
        option("No", enabled: false) {
            logBuf = logBuf + "X"
        }
        "#,
        &manifest,
    );

    assert_eq!(globals["skipMiddle"], Value::Int(1 + 20 + 9));
    assert_eq!(globals["skipBoth"], Value::Int(4 + 20 + 300));
    assert_eq!(
        globals["allDefaults"],
        Value::String("-5:2:0.25:true:hero:none:L".into())
    );
    assert_eq!(
        globals["contextualEnum"],
        Value::String("3:2:0.25:true:hero:set:O".into())
    );
    assert_eq!(
        globals["tupleDefault"],
        Value::Tuple(vec![Value::Int(7), Value::String("ok".into())])
    );
    assert_eq!(
        globals["durationDefault"],
        Value::Duration(ScriptDuration::from_nanos(350_000_000))
    );
    assert_eq!(
        globals["blockAllDefault"],
        Value::String("default=40".into())
    );
    assert_eq!(
        globals["blockPositional"],
        Value::String("custom=40".into())
    );
    assert_eq!(
        globals["blockLabeledSkip"],
        Value::String("default=21".into())
    );
    assert_eq!(globals["logBuf"], Value::String("[Yes]!(skip:No)".into()));

    // Declaration validation errors on defaults:
    for (bad_src, expected_msg) in [
        (
            "fn bad(a: Int = 1, b: Int) -> Int { a + b }",
            "non-default parameter `b` cannot follow a parameter with a default value",
        ),
        (
            "fn helper() -> Int { 1 }\nfn bad(a: Int = helper()) -> Int { a }",
            "compile-time constant literal",
        ),
        (
            "let x = \"hi\"\nfn bad(s: String = f\"{x}\") -> String { s }",
            "without format string interpolation",
        ),
        (
            "fn bad(x: Int = null) -> Int { x }",
            "`null` default value requires an Optional",
        ),
        (
            "struct S { v: Int }\nextend S { fn bad(self = 1) -> Int { self.v } }",
            "`self` parameter cannot declare a default value",
        ),
        (
            "protocol P { fn bad(self, x: Int = 1) -> Int }",
            "protocol method declarations cannot specify default parameter values",
        ),
    ] {
        let errs = compile_error_messages(bad_src, &manifest);
        assert!(
            errs.iter().any(|m| m.contains(expected_msg)),
            "expected `{expected_msg}` for `{bad_src}`, got: {errs:?}"
        );
    }
}

#[test]
fn cross_module_default_change_recompiles_caller_and_updates_fingerprints() {
    let mut registry = NativeRegistry::<Vec<Value>>::new();
    let observe = registry
        .register_raw_fn("observe", NativeEffect::Effect, |out: &mut Vec<Value>, call| {
            out.push(call.arguments[0].value.clone());
            Ok(Value::Unit)
        })
        .unwrap();
    registry
        .set_signature(
            observe,
            FunctionSignature {
                receiver: None,
                parameters: vec![ScriptType::String],
                variadic: None,
                result: ScriptType::Unit,
                auto_bounds: Vec::new(),
            },
        )
        .unwrap();
    let manifest = registry.manifest();

    let caller_source = r#"
        let .{ greet, Theme } = @theme
        let t = Theme.{ scale: 2.0 }
        observe(greet(target: "Hiraku") + "|" + t.accent + ":" + t.scale.toString())
    "#;

    let make_sources = |prefix_default: &str, accent_default: &str| {
        vec![
            ScriptSource {
                path: "theme.hks".into(),
                namespace: Some("theme".into()),
                source: format!(
                    r#"
                    global struct Theme {{
                        accent: String = "{accent_default}",
                        scale: Float = 1.0,
                    }}

                    global fn greet(prefix: String = "{prefix_default}", target: String = "World") -> String {{
                        prefix + ", " + target
                    }}
                    "#
                ),
            },
            ScriptSource {
                path: "entry.hks".into(),
                namespace: None,
                source: caller_source.into(),
            },
        ]
    };

    let sources_v1 = make_sources("Hello", "cobalt");
    let sources_v2 = make_sources("Welcome", "coral");

    let meta_v1: ProjectMetadata =
        resolve_project_metadata(&sources_v1, &manifest).expect("metadata v1");
    let meta_v2: ProjectMetadata =
        resolve_project_metadata(&sources_v2, &manifest).expect("metadata v2");

    assert_eq!(
        meta_v1
            .function_call_spec("theme.hks", "theme.greet")
            .expect("greet spec")
            .parameters[0]
            .default,
        Some(ConstValue::String("Hello".into()))
    );
    assert_eq!(
        meta_v2
            .function_call_spec("theme.hks", "theme.greet")
            .expect("greet spec")
            .parameters[0]
            .default,
        Some(ConstValue::String("Welcome".into()))
    );
    assert_ne!(
        meta_v1.module_call_interface_fingerprint("theme.hks"),
        meta_v2.module_call_interface_fingerprint("theme.hks"),
        "changing a default parameter or struct field default must invalidate module_call_interface_fingerprint"
    );

    let proj_v1 = compile_project(sources_v1, &manifest).expect("compile v1");
    let proj_v2 = compile_project(sources_v2, &manifest).expect("compile v2");

    let entry_id_v1 = proj_v1.paths["entry.hks"];
    let entry_id_v2 = proj_v2.paths["entry.hks"];
    let entry_fp_v1 = proj_v1.program.modules[entry_id_v1.0 as usize]
        .bytecode
        .fingerprint()
        .expect("fp v1");
    let entry_fp_v2 = proj_v2.program.modules[entry_id_v2.0 as usize]
        .bytecode
        .fingerprint()
        .expect("fp v2");
    assert_ne!(
        entry_fp_v1, entry_fp_v2,
        "caller module bytecode fingerprint must change when imported default constants change"
    );

    let run_project = |proj: hiraku_script::CompiledProject| -> Value {
        let entry = proj.paths["entry.hks"];
        let mut vm = LinkedVm::new(proj.program, entry).expect("linked vm");
        let mut out = Vec::new();
        loop {
            match vm.step().expect("step") {
                Some(LinkedVmEvent::Call(call)) => {
                    let res = registry.call(&mut out, &call).expect("observe call");
                    vm.resume(res).expect("resume");
                }
                Some(LinkedVmEvent::Completed(_)) => break,
                Some(LinkedVmEvent::Statement(_)) => {}
                Some(other) => panic!("unexpected event: {other:?}"),
                None => {}
            }
        }
        out.pop().expect("observed output")
    };

    assert_eq!(
        run_project(proj_v1),
        Value::String("Hello, Hiraku|cobalt:2".into())
    );
    assert_eq!(
        run_project(proj_v2),
        Value::String("Welcome, Hiraku|coral:2".into())
    );

    // §13 #9 & P2-C: Production `IncrementalProjectCache` + `compile_project_incremental`!
    // Genuinely skips `crate::vm::compile_with_hir_pass` for clean modules whose own `source_hash`
    // and transitive dependency call-interface fingerprints are unchanged:
    //   1. Cold populate compiles `theme.hks`, `helper.hks`, and `entry.hks` once (counts = 1).
    //   2. Editing `theme.hks`'s function body OR `@:range(...)` authoring attributes (without
    //      changing `= const` defaults or signature types!) recompiles ONLY `theme.hks`, genuinely
    //      skipping `compile_with_hir_pass` on caller `entry.hks` and `helper.hks` while re-linking
    //      executes `theme.hks`'s new body!
    //   3. Changing `= const` default values in `theme.hks` invalidates `entry.hks`'s dependency
    //      interface fingerprint in `IncrementalProjectCache`, genuinely invoking
    //      `compile_with_hir_pass` on BOTH `theme.hks` and caller `entry.hks` while keeping
    //      unrelated `helper.hks` warm-cached!
    let make_incremental_sources =
        |prefix_default: &str, accent_default: &str, scale_max: f64, separator: &str| {
            vec![
                ScriptSource {
                    path: "theme.hks".into(),
                    namespace: Some("theme".into()),
                    source: format!(
                        r#"
                        global struct Theme {{
                            accent: String = "{accent_default}",
                            @:range(0.5, {scale_max})
                            scale: Float = 1.0,
                        }}

                        global fn greet(
                            @:label("Greeting prefix")
                            prefix: String = "{prefix_default}",
                            target: String = "World",
                        ) -> String {{
                            prefix + "{separator}" + target
                        }}
                        "#
                    ),
                },
                ScriptSource {
                    path: "helper.hks".into(),
                    namespace: Some("helper".into()),
                    source: "global fn tag() -> String { \"ok\" }\n".into(),
                },
                ScriptSource {
                    path: "entry.hks".into(),
                    namespace: None,
                    source: caller_source.into(),
                },
            ]
        };

    let mut prod_cache = hiraku_script::IncrementalProjectCache::new();

    // 1. Cold populate in production `IncrementalProjectCache`.
    let s1 = make_incremental_sources("Hello", "cobalt", 4.0, ", ");
    let (inc_p1, rep1) =
        hiraku_script::compile_project_incremental(s1.clone(), &manifest, &mut prod_cache)
            .expect("incremental build 1");
    assert_eq!(
        run_project(inc_p1),
        Value::String("Hello, Hiraku|cobalt:2".into())
    );
    assert_eq!(rep1.compiled_modules.len(), 3);
    assert!(rep1.cached_modules.is_empty());
    assert_eq!(prod_cache.compile_count("theme.hks"), 1);
    assert_eq!(prod_cache.compile_count("helper.hks"), 1);
    assert_eq!(prod_cache.compile_count("entry.hks"), 1);

    // 2. No-op warm rebuild: 0 modules recompiled (`compile_with_hir_pass` skipped for all 3!).
    let (inc_p1_warm, rep1_warm) =
        hiraku_script::compile_project_incremental(s1, &manifest, &mut prod_cache)
            .expect("incremental warm no-op");
    assert_eq!(
        run_project(inc_p1_warm),
        Value::String("Hello, Hiraku|cobalt:2".into())
    );
    assert!(rep1_warm.compiled_modules.is_empty());
    assert_eq!(rep1_warm.cached_modules.len(), 3);
    assert_eq!(prod_cache.total_compilations(), 3);

    // 3. `@:range(...)` authoring metadata + callee body change in `theme.hks` (`scale_max` 4.0 ->
    //    8.0, separator `", "` -> `" :: "`): ONLY `theme.hks` compiles; caller `entry.hks` and
    //    `helper.hks` genuinely skip `compile_with_hir_pass`, yet re-linked execution runs the new
    //    callee body!
    let s2 = make_incremental_sources("Hello", "cobalt", 8.0, " :: ");
    let (inc_p2, rep2) =
        hiraku_script::compile_project_incremental(s2, &manifest, &mut prod_cache)
            .expect("incremental metadata + body edit");
    assert_eq!(
        run_project(inc_p2),
        Value::String("Hello :: Hiraku|cobalt:2".into())
    );
    assert_eq!(rep2.compiled_modules, vec!["theme.hks".to_string()]);
    assert!(rep2.cached_modules.contains(&"entry.hks".to_string()));
    assert!(rep2.cached_modules.contains(&"helper.hks".to_string()));
    assert_eq!(prod_cache.compile_count("theme.hks"), 2);
    assert_eq!(prod_cache.compile_count("helper.hks"), 1);
    assert_eq!(
        prod_cache.compile_count("entry.hks"),
        1,
        "callee body & @:range metadata edits without `= const` default change must NOT recompile caller `entry.hks`"
    );

    // 4. Independent HKS function `= const` default change (`"Hello"` -> `"Welcome"`, struct
    //    default kept at `"cobalt"`): invalidates `entry.hks` in production `IncrementalProjectCache`!
    let s3_fn_only = make_incremental_sources("Welcome", "cobalt", 8.0, " :: ");
    let (inc_p3_fn, rep3_fn) =
        hiraku_script::compile_project_incremental(s3_fn_only, &manifest, &mut prod_cache)
            .expect("incremental function-only default change");
    assert_eq!(
        run_project(inc_p3_fn),
        Value::String("Welcome :: Hiraku|cobalt:2".into())
    );
    assert!(rep3_fn.compiled_modules.contains(&"theme.hks".to_string()));
    assert!(rep3_fn.compiled_modules.contains(&"entry.hks".to_string()));
    assert_eq!(rep3_fn.cached_modules, vec!["helper.hks".to_string()]);
    assert_eq!(prod_cache.compile_count("theme.hks"), 3);
    assert_eq!(prod_cache.compile_count("helper.hks"), 1);
    assert_eq!(prod_cache.compile_count("entry.hks"), 2);

    // 5. Independent HKS nominal struct field `= const` default change (`"cobalt"` -> `"coral"`,
    //    function default kept at `"Welcome"`): ALSO invalidates `entry.hks`!
    let s4_struct_only = make_incremental_sources("Welcome", "coral", 8.0, " :: ");
    let (inc_p4_struct, rep4_struct) =
        hiraku_script::compile_project_incremental(s4_struct_only, &manifest, &mut prod_cache)
            .expect("incremental struct-only default change");
    assert_eq!(
        run_project(inc_p4_struct),
        Value::String("Welcome :: Hiraku|coral:2".into())
    );
    assert!(rep4_struct.compiled_modules.contains(&"theme.hks".to_string()));
    assert!(rep4_struct.compiled_modules.contains(&"entry.hks".to_string()));
    assert_eq!(rep4_struct.cached_modules, vec!["helper.hks".to_string()]);
    assert_eq!(prod_cache.compile_count("theme.hks"), 4);
    assert_eq!(
        prod_cache.compile_count("helper.hks"),
        1,
        "unrelated module `helper.hks` must skip `compile_with_hir_pass`"
    );
    assert_eq!(
        prod_cache.compile_count("entry.hks"),
        3,
        "imported struct field `= const` default change must independently recompile caller `entry.hks`"
    );

    // 6. Declaration-only cycle modules (`a.hks` <-> `b.hks`) are accurately counted in
    //    `compile_count()` and `total_compilations()` even though mutual cycles are uncached!
    let mut cycle_cache = hiraku_script::IncrementalProjectCache::new();
    let cycle_sources = vec![
        ScriptSource {
            path: "a.hks".into(),
            namespace: Some("a".into()),
            source: "global fn fromA() -> Int { @b.fromB() }\n".into(),
        },
        ScriptSource {
            path: "b.hks".into(),
            namespace: Some("b".into()),
            source: "global fn fromB() -> Int { if false { @a.fromA() } else { 7 } }\n".into(),
        },
    ];
    let (_, cyc_rep1) =
        hiraku_script::compile_project_incremental(cycle_sources.clone(), &manifest, &mut cycle_cache)
            .expect("declaration-only cycle build 1");
    assert_eq!(cyc_rep1.compiled_modules.len(), 2);
    assert_eq!(cycle_cache.compile_count("a.hks"), 1);
    assert_eq!(cycle_cache.compile_count("b.hks"), 1);
    assert_eq!(cycle_cache.total_compilations(), 2);

    let (_, cyc_rep2) =
        hiraku_script::compile_project_incremental(cycle_sources, &manifest, &mut cycle_cache)
            .expect("declaration-only cycle build 2");
    assert_eq!(cyc_rep2.compiled_modules.len(), 2);
    assert_eq!(cycle_cache.compile_count("a.hks"), 2);
    assert_eq!(cycle_cache.compile_count("b.hks"), 2);
    assert_eq!(cycle_cache.total_compilations(), 4);

    // 7. `P1-07` — Native sidecar `default_value` change (`1` -> `2`) invalidates warm
    //    `IncrementalProjectCache` and materializes `2` into bytecode, whereas pure UI presentation
    //    edits (`display_label`, `category`, `doc`, `suggested_seed`) skip recompilation AND keep
    //    `manifest.hash()` 100% invariant!
    let mut native_reg = NativeRegistry::<Vec<i64>>::new();
    let step_fn_id = native_reg
        .register_raw_fn(
            "nativeStep",
            NativeEffect::Pure,
            |captured: &mut Vec<i64>, call: &BuiltinCall| {
                let n = match call.arguments.first().map(|a| &a.value) {
                    Some(Value::Int(v)) => *v,
                    other => {
                        return Err(NativeError::message(format!("expected Int, got {other:?}")));
                    }
                };
                let computed = n * 10;
                captured.push(computed);
                Ok(Value::Int(computed))
            },
        )
        .expect("register nativeStep");
    native_reg
        .set_signature(
            step_fn_id,
            FunctionSignature {
                receiver: None,
                parameters: vec![ScriptType::Int],
                variadic: None,
                result: ScriptType::Int,
                auto_bounds: Vec::new(),
            },
        )
        .expect("set nativeStep signature");

    let mut native_manifest = native_reg.manifest();
    native_manifest.set_authoring_metadata(
        step_fn_id,
        NativeAuthoringMeta::new()
            .with_display_label("Native Step v1")
            .with_category("Core")
            .with_parameters(vec![
                NativeParamAuthoringMeta::from_rust_ident("amount")
                    .with_external_label("amount")
                    .with_display_label("Amount v1")
                    .with_default(ConstValue::Int(1))
                    .with_seed(ConstValue::Int(1)),
            ]),
    );
    let base_runtime_hash = native_manifest.hash();

    let run_native_proj =
        |proj: hiraku_script::CompiledProject, reg: &NativeRegistry<Vec<i64>>| -> Value {
            let entry_id = proj.paths["entry.hks"];
            let mut vm = LinkedVm::new(proj.program, entry_id).expect("linked vm");
            let mut captured = Vec::new();
            loop {
                match vm.step().expect("vm step") {
                    Some(LinkedVmEvent::Call(call)) => {
                        let res = reg.call(&mut captured, &call).expect("nativeStep call");
                        vm.resume(res).expect("resume");
                    }
                    Some(LinkedVmEvent::Completed(_)) => break,
                    Some(LinkedVmEvent::Statement(_)) => {}
                    Some(other) => panic!("unexpected event: {other:?}"),
                    None => {}
                }
            }
            Value::Int(captured.pop().expect("captured nativeStep result"))
        };

    let native_caller_sources = vec![ScriptSource {
        path: "entry.hks".into(),
        namespace: None,
        source: "global let out = nativeStep()\n".into(),
    }];
    let mut native_cache = hiraku_script::IncrementalProjectCache::new();

    // Cold build with native sidecar default `= 1` -> `out == 10`.
    let (np1, nrep1) = hiraku_script::compile_project_incremental(
        native_caller_sources.clone(),
        &native_manifest,
        &mut native_cache,
    )
    .expect("native default=1 build");
    assert_eq!(run_native_proj(np1, &native_reg), Value::Int(10));
    assert_eq!(nrep1.compiled_modules, vec!["entry.hks".to_string()]);
    assert_eq!(native_cache.compile_count("entry.hks"), 1);

    // Pure UI sidecar metadata change (`display_label`, `category`, `doc`, `suggested_seed`):
    // `manifest.hash()` AND `manifest.call_interface_hash()` stay unchanged -> 0 recompilations!
    let call_hash_v1 = native_manifest.call_interface_hash();
    native_manifest.set_authoring_metadata(
        step_fn_id,
        NativeAuthoringMeta::new()
            .with_doc("Updated doc comment only")
            .with_display_label("Native Step UI Renamed")
            .with_category("Polished UI Category")
            .with_parameters(vec![
                NativeParamAuthoringMeta::from_rust_ident("amount")
                    .with_external_label("amount")
                    .with_display_label("Amount UI Renamed")
                    .with_default(ConstValue::Int(1))
                    .with_seed(ConstValue::Int(99)),
            ]),
    );
    assert_eq!(native_manifest.hash(), base_runtime_hash);
    assert_eq!(native_manifest.call_interface_hash(), call_hash_v1);
    let (np_ui, nrep_ui) = hiraku_script::compile_project_incremental(
        native_caller_sources.clone(),
        &native_manifest,
        &mut native_cache,
    )
    .expect("native UI-only metadata rebuild");
    assert_eq!(run_native_proj(np_ui, &native_reg), Value::Int(10));
    assert!(
        nrep_ui.compiled_modules.is_empty(),
        "pure UI sidecar metadata edits must skip recompilation"
    );
    assert_eq!(native_cache.compile_count("entry.hks"), 1);

    // Compile-time native sidecar `default_value` change (`1` -> `2`):
    // `manifest.hash()` STILL stays identical (§13 #19), while `call_interface_hash()` changes
    // and `IncrementalProjectCache` recompiles `entry.hks` so `out == 20`!
    native_manifest.set_authoring_metadata(
        step_fn_id,
        NativeAuthoringMeta::new()
            .with_doc("Updated doc comment only")
            .with_display_label("Native Step UI Renamed")
            .with_category("Polished UI Category")
            .with_parameters(vec![
                NativeParamAuthoringMeta::from_rust_ident("amount")
                    .with_external_label("amount")
                    .with_display_label("Amount UI Renamed")
                    .with_default(ConstValue::Int(2))
                    .with_seed(ConstValue::Int(99)),
            ]),
    );
    assert_eq!(
        native_manifest.hash(),
        base_runtime_hash,
        "BuiltinManifest::hash() must remain invariant even when sidecar metadata is updated"
    );
    assert_ne!(
        native_manifest.call_interface_hash(),
        call_hash_v1,
        "BuiltinManifest::call_interface_hash() must change when native parameter default_value changes"
    );
    let (np2, nrep2) = hiraku_script::compile_project_incremental(
        native_caller_sources,
        &native_manifest,
        &mut native_cache,
    )
    .expect("native default=2 incremental rebuild");
    assert_eq!(
        nrep2.compiled_modules,
        vec!["entry.hks".to_string()],
        "changing native sidecar default_value 1 -> 2 must invalidate warm IncrementalProjectCache"
    );
    assert_eq!(native_cache.compile_count("entry.hks"), 2);
    assert_eq!(
        run_native_proj(np2, &native_reg),
        Value::Int(20),
        "recompiled bytecode must materialize updated native default `2` (`2 * 10 == 20`)"
    );
}

#[test]
fn nominal_struct_defaults_vs_untyped_record_and_partial_record_absence() {
    // Register a native function accepting `PartialRecord({ x: Int, y: Int })` and returning
    // the exact comma-joined keys present in the runtime `Value::Map`!
    let mut registry = NativeRegistry::<Vec<Value>>::new();
    let inspect_patch = registry
        .register_raw_fn("inspectPatch", NativeEffect::Pure, |_, call: &BuiltinCall| {
            let Some(arg) = call.arguments.first() else {
                return Err(NativeError::message("missing patch arg"));
            };
            let Value::Map(fields) = &arg.value else {
                return Err(NativeError::message("expected map value"));
            };
            let mut pairs = Vec::new();
            for (k, v) in fields {
                if let Value::Int(n) = v {
                    pairs.push(format!("{k}={n}"));
                } else {
                    pairs.push(format!("{k}=?"));
                }
            }
            Ok(Value::String(pairs.join(",")))
        })
        .expect("register inspectPatch");
    registry
        .set_signature(
            inspect_patch,
            FunctionSignature {
                receiver: None,
                parameters: vec![ScriptType::PartialRecord(BTreeMap::from([
                    ("x".into(), ScriptType::Int),
                    ("y".into(), ScriptType::Int),
                ]))],
                variadic: None,
                result: ScriptType::String,
                auto_bounds: Vec::new(),
            },
        )
        .expect("set PartialRecord signature");
    registry
        .register_fn(
            "emitVal",
            NativeEffect::Effect,
            |captured: &mut Vec<Value>, val: Value| {
                captured.push(val);
                Ok(())
            },
        )
        .expect("register emitVal");
    let manifest = registry.manifest();

    let source = r#"
        struct S {
            x: Int = 1,
            y: Int,
            z: Int = 3,
        }

        // 1. Explicit nominal `S.{ y: 2 }` materializes `x = 1, z = 3` in declared field_order.
        let s1 = S.{ y: 2 }
        emitVal(s1.x * 100 + s1.y * 10 + s1.z)
        emitVal(s1)

        // 2. Contextually typed `let s2: S = .{ y: 2 }` materializes `x = 1, z = 3`.
        let s2: S = .{ y: 2 }
        emitVal(s2.x * 100 + s2.y * 10 + s2.z)

        // 3. Untyped `let anon = .{ y: 2 }` stays an anonymous record with ONLY `y`.
        let anon = .{ y: 2 }
        emitVal(anon)

        // 4. `PartialRecord` context `.{ y: 2 }` preserves absence of `x`!
        emitVal(inspectPatch(.{ y: 2 }))
    "#;

    let proj = compile_project(
        vec![ScriptSource {
            path: "main.hks".into(),
            namespace: None,
            source: source.into(),
        }],
        &manifest,
    )
    .expect("compile project");
    let mut vm = LinkedVm::new(proj.program, proj.paths["main.hks"]).expect("linked vm");
    let mut captured = Vec::new();
    loop {
        match vm.step().expect("step") {
            Some(LinkedVmEvent::Completed(_)) => break,
            Some(LinkedVmEvent::Statement(_)) => {}
            Some(LinkedVmEvent::Call(call)) => {
                let out = registry.call(&mut captured, &call).expect("native call");
                vm.resume(out).expect("resume");
            }
            Some(other) => panic!("unexpected event: {other:?}"),
            None => {}
        }
    }

    assert_eq!(captured[0], Value::Int(123));
    if let Value::Typed { value, .. } = &captured[1]
        && let Value::Map(fields) = value.as_ref()
    {
        let keys: Vec<&str> = fields.keys().map(String::as_str).collect();
        assert_eq!(keys, vec!["x", "y", "z"], "nominal struct fields must preserve declared field_order");
    } else {
        panic!("expected typed struct map, got: {:?}", captured[1]);
    }
    assert_eq!(captured[2], Value::Int(123));
    if let Value::Map(anon_fields) = &captured[3] {
        let keys: Vec<&str> = anon_fields.keys().map(String::as_str).collect();
        assert_eq!(keys, vec!["y"], "untyped record literal must only contain `y`");
    } else {
        panic!("expected anonymous record map, got: {:?}", captured[3]);
    }
    assert_eq!(
        captured[4],
        Value::String("y=2".into()),
        "PartialRecord must preserve absence of `x` rather than filling nominal struct defaults"
    );

    // Untyped `.{ y: 2 }` does NOT gain an `x` field (cannot satisfy `.{ x: Int, y: Int }` or `S`)!
    let err_anon = compile_error_messages(
        "struct S { x: Int = 1, y: Int }\nlet anon = .{ y: 2 }\nlet bad: .{ x: Int, y: Int } = anon",
        &empty_manifest(),
    );
    assert!(
        !err_anon.is_empty(),
        "anonymous record literal must not inherit nominal struct field `x`"
    );

    // `S.{ x: null, y: 2 }` fails because `x` is non-Optional `Int`.
    let err_null = compile_error_messages(
        "struct S { x: Int = 1, y: Int }\nlet bad = S.{ x: null, y: 2 }",
        &empty_manifest(),
    );
    assert!(!err_null.is_empty());

    // `S.{}` fails because `y` is required.
    let err_missing = compile_error_messages(
        "struct S { x: Int = 1, y: Int }\nlet bad = S.{}",
        &empty_manifest(),
    );
    assert!(!err_missing.is_empty());

    // `struct A { x: Int = 1 }` and `struct B { x: Int = 2 }` keep identical structural field maps.
    let eq_prog = parse_program("struct A { x: Int = 1 }\nstruct B { x: Int = 2 }").unwrap();
    let arena = HirArena::new();
    let hir = lower_to_hir(&arena, &eq_prog, None).unwrap();
    let [
        ScriptType::Struct { fields: fa, .. },
        ScriptType::Struct { fields: fb, .. },
    ] = hir.nominal_types.as_slice()
    else {
        panic!("expected two nominal struct schemas");
    };
    assert_eq!(
        fa, fb,
        "field defaults must stay out of ScriptType::Struct.fields so structural equivalence is unchanged"
    );

    // Structural record type annotations `.{ x: Int = 1 }` and `.{ @:range(0, 1) x: Float }` are rejected!
    let err_structural_def = parse_program("fn bad(v: .{ x: Int = 1 }) {}")
        .expect_err("structural record type must reject field defaults");
    assert!(
        err_structural_def
            .iter()
            .any(|e| e.message.contains("nominal `struct` declarations")),
        "{err_structural_def:?}"
    );
    let err_structural_attr = parse_program("fn bad(v: .{ @:range(0.0, 1.0) x: Float }) {}")
        .expect_err("structural record type must reject field attributes");
    assert!(
        err_structural_attr
            .iter()
            .any(|e| e.message.contains("nominal `struct` declarations")),
        "{err_structural_attr:?}"
    );
}

#[test]
fn self_referential_cyclic_structs_support_unattributed_and_attributed_default_fields() {
    let manifest = empty_manifest();

    // 1. Self-referential `struct Ring { next: Ring? }` with cyclic global assignment
    //    (matching `scene::widgets::tests::reactive_inputs_follow_alias_mutation_local_override_and_new_sessions`).
    let globals_plain = eval_standalone_globals(
        r#"
        struct Ring { next: Ring? }
        global let unread = Ring.{ next: null }
        unread.next = unread
        global let ok = true
        "#,
        &manifest,
    );
    assert_eq!(globals_plain["ok"], Value::Bool(true));

    // 2. Self-referential struct with field `@:label(...)` attribute and `= null` / `= "root"` defaults!
    let globals_attributed = eval_standalone_globals(
        r#"
        struct Ring {
            @:label("Node Label")
            label: String = "root",
            @:label("Next Node")
            next: Ring? = null,
        }
        global let rootRing = Ring.{}
        rootRing.next = rootRing
        global let rootLabel = rootRing.label
        "#,
        &manifest,
    );
    assert_eq!(
        globals_attributed["rootLabel"],
        Value::String("root".into())
    );

    // 3. Invalid `@:range` or `= null` on non-optional field in a self-referential struct STILL errors!
    let bad_range = compile_error_messages(
        "struct Ring { @:range(0, 10) label: String, next: Ring? }",
        &manifest,
    );
    assert!(
        bad_range
            .iter()
            .any(|m| m.contains("@:range requires a numeric or Duration type")),
        "expected @:range type error on self-referential struct, got: {bad_range:?}"
    );
}

#[test]
fn closed_attribute_registry_targets_validation_and_symbol_manifest_purity() {
    let manifest = empty_manifest();
    let valid_source = r#"
        @:label("Blend ModeTitle")
        enum BlendMode {
            @:label("Normal Blend")
            normal,
            @:label("Additive Glow")
            additive,
        }

        @:mustUse
        @:label("Camera Shake Preset")
        struct ShakeSpec {
            @:group("Timing Inspector Group")
            @:label("Shake Duration Display")
            @:range(0ms, 5s, soft: (50ms, 2s), step: 50ms)
            duration: Duration = 300ms,

            @:range(0.0, 4.0, soft: (0.0, 1.0), step: 0.05, precision: 2, unit: "x")
            @:quickPicks(("Subtle", 0.25), ("Heavy", 1.0))
            intensity: Float = 0.5,

            @:asset(.texture)
            maskPath: String? = null,
        }

        extend ShakeSpec {
            @:fluent(group: "Camera", label: "With Intensity", order: 1)
            fn withIntensity(
                self,
                @:range(0.0, 4.0, step: 0.05)
                @:seed(0.75)
                value: Float = 1.0,
            ) -> ShakeSpec {
                ShakeSpec.{ duration: self.duration, intensity: value, maskPath: self.maskPath }
            }
        }

        @:entry
        @:role(.contentBuilder)
        @:preview(.liveOverride)
        global fn buildShake(
            @:asset(.sfx)
            cue: String = "rumble",
        ) -> ShakeSpec {
            ShakeSpec.{}.withIntensity(1.25)
        }
    "#;

    let parsed = parse_program(valid_source).expect("valid attributed source must parse");
    let arena = HirArena::new();
    let hir = lower_to_hir(&arena, &parsed, Some(&manifest)).expect("valid attributed HIR");
    let bytecode = compile_with_manifest(&parsed, 0, &manifest).expect("valid attributed bytecode");

    // Verify pure Authoring UI strings and attribute symbols NEVER pollute runtime SymbolManifest!
    for forbidden_ui_string in [
        "Blend ModeTitle",
        "Normal Blend",
        "Additive Glow",
        "Camera Shake Preset",
        "Timing Inspector Group",
        "Shake Duration Display",
        "Subtle",
        "Heavy",
        "With Intensity",
        "Camera",
        "texture",
        "sfx",
        "contentBuilder",
        "liveOverride",
    ] {
        assert!(
            hir.symbols.find(forbidden_ui_string).is_none(),
            "pure Authoring string/symbol `{forbidden_ui_string}` leaked into HirProgram.symbols!"
        );
        assert!(
            bytecode.symbols.find(forbidden_ui_string).is_none(),
            "pure Authoring string/symbol `{forbidden_ui_string}` leaked into Bytecode.symbols!"
        );
    }

    // Formatting roundtrip preserves tight `@:attr(...)` without inserting spaces before `(`.
    let formatted =
        format_source(valid_source, FormatOptions::default()).expect("format attributed source");
    assert!(formatted.contains("@:range(0ms, 5s, soft: (50ms, 2s), step: 50ms)"));
    assert!(!formatted.contains("@:range ("));
    assert_eq!(
        format_source(&formatted, FormatOptions::default()).expect("idempotent format"),
        formatted
    );

    // Invalid syntax & semantic attribute rejections (Astra §13):
    for (bad_src, expected_err) in [
        (
            "@:range (0.0, 1.0)\nstruct S { x: Float }",
            "tight parentheses `@:name(...)` without whitespace before `(`",
        ),
        (
            "@:customUnknownAttr\nfn f() {}",
            "unknown attribute `@:customUnknownAttr`",
        ),
        (
            "@:fluent\nstruct S { x: Int }",
            "@:fluent applies only to functions and methods, not structs",
        ),
        (
            "fn f(@:entry x: Int) -> Int { x }",
            "@:entry applies only to functions, not parameters",
        ),
        (
            "let hi = 1.0\nfn f(@:range(0.0, hi) x: Float) -> Float { x }",
            "compile-time constant literal",
        ),
        (
            "fn f(@:range(10.0, 0.0) x: Float) -> Float { x }",
            "@:range minimum bound must be <= maximum bound",
        ),
        (
            "fn f(@:range(0.0, 1.0, step: 0.0) x: Float) -> Float { x }",
            "@:range `step` must be strictly greater than 0",
        ),
        (
            "fn f(@:range(0.0, 1.0, step: -0.25) x: Float) -> Float { x }",
            "@:range `step` must be strictly greater than 0",
        ),
        (
            "fn f(@:range(0.0, 1.0, soft: (-0.5, 0.5)) x: Float) -> Float { x }",
            "soft minimum must lie within hard range",
        ),
        (
            "fn f(@:range(0.0, 1.0, soft: (0.2, 2.0)) x: Float) -> Float { x }",
            "soft maximum must lie within hard range",
        ),
        (
            "fn f(@:range(0, 10) name: String) -> String { name }",
            "@:range requires a numeric or Duration type",
        ),
        (
            "fn f(@:asset(.texture) count: Int) -> Int { count }",
            "@:asset applies only to `String` or `String?` types",
        ),
        (
            "fn f(@:asset(.notARealAssetKind) path: String) -> String { path }",
            "unknown @:asset kind `.notARealAssetKind`",
        ),
    ] {
        let errs = compile_error_messages(bad_src, &manifest);
        assert!(
            errs.iter().any(|m| m.contains(expected_err)),
            "expected `{expected_err}` for:\n{bad_src}\ngot: {errs:?}"
        );
    }
}

mod derive_invariance_v1 {
    use super::*;

    hks_define! {
        #[hks(effect = pure)]
        pub enum BlendCurve {
            Linear,
            Step(i64),
        }

        impl BlendCurve {
            #[getter]
            pub fn linear() -> Self {
                Self::Linear
            }

            pub fn step(sub_steps: i64) -> Self {
                Self::Step(sub_steps)
            }
        }
    }

    #[hks_module("fx", effect = effect)]
    mod api {
        use hiraku_script::native::NativeError;

        #[hks]
        pub fn fade_to(
            _: &mut (),
            target_alpha: f64,
            fade_ms: Option<i64>,
        ) -> Result<f64, NativeError> {
            Ok(target_alpha + fade_ms.unwrap_or(0) as f64)
        }
    }

    pub fn register(registry: &mut NativeRegistry<()>) {
        BlendCurve::register_hks(registry).unwrap();
        api::register_hks(registry).unwrap();
    }
}

mod derive_invariance_v2 {
    use super::*;

    hks_define! {
        #[hks(effect = pure, category = "Animation Curves")]
        pub enum BlendCurve {
            Linear,
            Step(i64),
        }

        impl BlendCurve {
            /// Linear 1:1 interpolation curve.
            #[getter]
            #[hks(effect = pure, label = "Linear Curve")]
            pub fn linear() -> Self {
                Self::Linear
            }

            /// Stepped discrete interpolation curve.
            #[hks(effect = pure, label = "Discrete Step", icon = "steps")]
            pub fn step(
                #[hks(label = "Subdivision Count", range(1, 32, step = 1), seed = 4)]
                subdivision_count: i64,
            ) -> Self {
                Self::Step(subdivision_count)
            }
        }
    }

    #[hks_module("fx", effect = effect)]
    mod api {
        use hiraku_script::native::NativeError;

        /// Smoothly animates opacity toward the target alpha value.
        #[hks(
            label = "Fade Opacity",
            category = "Compositing & Opacity",
            icon = "sparkles",
            preview = "liveOverride",
            fluent(group = "Opacity", repeatable = false, order = 10)
        )]
        pub fn fade_to(
            _: &mut (),
            #[hks(
                label = "Target Opacity",
                group = "Blending",
                range(0.0, 1.0, step = 0.05, soft_min = 0.1, soft_max = 0.9, unit = "%", decimals = 2),
                seed = 0.8
            )]
            target_opacity: f64,
            #[hks(
                label = "Fade Duration (ms)",
                placeholder = "250",
                subtype = "durationMs"
            )]
            duration_ms: Option<i64>,
        ) -> Result<f64, NativeError> {
            Ok(target_opacity + duration_ms.unwrap_or(0) as f64)
        }
    }

    pub fn register(registry: &mut NativeRegistry<()>) {
        BlendCurve::register_hks(registry).unwrap();
        api::register_hks(registry).unwrap();
    }
}

#[test]
fn derive_sidecar_metadata_preserves_builtin_manifest_rehash_and_supports_native_labels() {
    let mut reg_v1 = NativeRegistry::<()>::new();
    derive_invariance_v1::register(&mut reg_v1);
    let manifest_v1 = reg_v1.manifest();

    let mut reg_v2 = NativeRegistry::<()>::new();
    derive_invariance_v2::register(&mut reg_v2);
    let mut manifest_v2 = reg_v2.manifest();

    // CRITICAL INVARIANT: Changing Rust doc comments, parameter names, display labels,
    // categories, icons, fluent hints, and slider ranges MUST NOT change `BuiltinManifest::hash()`
    // or pollute `SymbolManifest`!
    assert_eq!(
        manifest_v1.hash(),
        manifest_v2.hash(),
        "BuiltinManifest::rehash() must be 100% invariant to sidecar UI/authoring metadata changes"
    );
    assert_eq!(
        manifest_v1.symbols().symbols(),
        manifest_v2.symbols().symbols(),
        "sidecar native authoring metadata must never intern strings into SymbolManifest"
    );

    let fade_id = manifest_v2
        .resolve_selector("fx", "fadeTo")
        .expect("fx.fadeTo builtin");
    let meta = manifest_v2
        .authoring_metadata(fade_id)
        .expect("sidecar authoring metadata for fx.fadeTo");
    assert_eq!(
        meta.doc.as_deref(),
        Some("Smoothly animates opacity toward the target alpha value.")
    );
    assert_eq!(meta.display_label.as_deref(), Some("Fade Opacity"));
    assert_eq!(meta.category.as_deref(), Some("Compositing & Opacity"));
    assert_eq!(meta.icon.as_deref(), Some("sparkles"));
    assert_eq!(meta.parameters.len(), 2);

    let p0 = &meta.parameters[0];
    assert_eq!(p0.names.rust_ident, "target_opacity");
    assert_eq!(p0.names.external_label, "targetOpacity");
    assert_eq!(p0.names.display_label, "Target Opacity");
    assert!(!p0.is_option);
    assert_eq!(
        p0.suggested_seed,
        Some(ConstValue::Float(AuthoringFloat(0.8)))
    );
    let range = p0.range.as_ref().expect("range metadata");
    assert_eq!(range.min, AuthoringFloat(0.0));
    assert_eq!(range.max, AuthoringFloat(1.0));
    assert_eq!(range.step, Some(AuthoringFloat(0.05)));
    assert_eq!(range.soft_min, Some(AuthoringFloat(0.1)));
    assert_eq!(range.soft_max, Some(AuthoringFloat(0.9)));
    assert_eq!(range.unit.as_deref(), Some("%"));
    assert_eq!(range.decimals, Some(2));

    let p1 = &meta.parameters[1];
    assert_eq!(p1.names.rust_ident, "duration_ms");
    assert_eq!(p1.names.external_label, "durationMs");
    assert_eq!(p1.names.display_label, "Fade Duration (ms)");
    assert!(p1.is_option);

    // Mutating sidecar metadata directly on BuiltinManifest also leaves hash unchanged
    // and roundtrips cleanly through HSON and BHSON!
    let hash_before = manifest_v2.hash();
    manifest_v2.set_authoring_metadata(
        BuiltinId(999_999),
        NativeAuthoringMeta::new()
            .with_display_label("Raw Helper")
            .with_parameters(vec![NativeParamAuthoringMeta::from_rust_ident("clip_id")]),
    );
    assert_eq!(manifest_v2.hash(), hash_before);

    let encoded_hson = hson::to_vec(&manifest_v2).expect("HSON encode BuiltinManifest");
    let decoded_hson: BuiltinManifest =
        hson::from_slice(&encoded_hson).expect("HSON decode BuiltinManifest");
    assert_eq!(decoded_hson, manifest_v2);

    let encoded_bhson = bhson::to_vec(&manifest_v2).expect("BHSON encode BuiltinManifest");
    let decoded_bhson: BuiltinManifest =
        bhson::from_slice(&encoded_bhson).expect("BHSON decode BuiltinManifest");
    assert_eq!(decoded_bhson, manifest_v2);

    // Verify HKS scripts can invoke `fx.fadeTo` and `BlendCurve` static methods with camelCase labels,
    // use `.linear` as a constant parameter default for `BlendCurve`, and reject out-of-order labels!
    let curve_ty = derive_invariance_v2::BlendCurve::hks_script_type(&mut reg_v2);
    let _ = curve_ty;
    let hks_prog = parse_program(
        r#"
        fn useCurve(curve: BlendCurve = .linear) -> BlendCurve {
            curve
        }
        let c1 = useCurve()
        let c2: BlendCurve = .step(subdivisionCount: 8)
        let r1 = fx.fadeTo(targetOpacity: 0.5, durationMs: 100)
        let r2 = fx.fadeTo(targetOpacity: 0.75)
        "#,
    )
    .expect("parse native labeled HKS");
    compile_with_manifest(&hks_prog, 0, &manifest_v2)
        .expect("compile native labeled HKS with BlendCurve `.linear` default");

    // Out-of-order native labels are rejected!
    let bad_native_labels =
        compile_error_messages("fx.fadeTo(durationMs: 100, targetOpacity: 0.5)", &manifest_v2);
    assert!(
        bad_native_labels
            .iter()
            .any(|m| m.contains("out of declaration order")),
        "expected out-of-order native label rejection, got: {bad_native_labels:?}"
    );
}
