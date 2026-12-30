use hiraku_script::{
    BYTECODE_VERSION, BuiltinId, BuiltinManifest, FunctionSignature, LinkedVm, LinkedVmEvent,
    NativeEffect, ScriptSource, ScriptType, Value, Vm, compile_project,
    compile_with_manifest, native::NativeRegistry, parse_program,
};

fn base_registry() -> NativeRegistry<Vec<Value>> {
    let mut registry = NativeRegistry::new();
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
                parameters: vec![ScriptType::Any],
                variadic: None,
                result: ScriptType::Unit,
                auto_bounds: Vec::new(),
            },
        )
        .unwrap();
    registry
}

fn run_project(sources: Vec<ScriptSource>, registry: &NativeRegistry<Vec<Value>>) -> Vec<Value> {
    let project = compile_project(sources, &registry.manifest())
        .unwrap_or_else(|errors| panic!("expected compile success, got: {errors:?}"));
    let mut vm = LinkedVm::new(project.program, project.paths["main.hks"]).expect("vm");
    let mut out = Vec::new();
    for _ in 0..50_000 {
        match vm.step().expect("vm step") {
            Some(LinkedVmEvent::Call(call)) => {
                let res = registry.call(&mut out, &call).expect("native call");
                vm.resume(res).expect("resume");
            }
            Some(LinkedVmEvent::Completed(_)) => return out,
            Some(LinkedVmEvent::Statement(_)) | None => {}
            event => panic!("unexpected event: {event:?}"),
        }
    }
    panic!("program did not finish");
}

fn run_project_result(
    sources: Vec<ScriptSource>,
    registry: &NativeRegistry<Vec<Value>>,
) -> Result<Vec<Value>, String> {
    let project = compile_project(sources, &registry.manifest())
        .unwrap_or_else(|errors| panic!("expected compile success, got: {errors:?}"));
    let mut vm = LinkedVm::new(project.program, project.paths["main.hks"])
        .map_err(|e| format!("{e:?}"))?;
    let mut out = Vec::new();
    for _ in 0..50_000 {
        match vm.step().map_err(|e| format!("{e:?}"))? {
            Some(LinkedVmEvent::Call(call)) => {
                let res = registry.call(&mut out, &call).map_err(|e| format!("{e:?}"))?;
                vm.resume(res).map_err(|e| format!("{e:?}"))?;
            }
            Some(LinkedVmEvent::Completed(_)) => return Ok(out),
            Some(LinkedVmEvent::Statement(_)) | None => {}
            event => panic!("unexpected event: {event:?}"),
        }
    }
    panic!("program did not finish");
}

fn run(text: &str) -> Vec<Value> {
    let registry = base_registry();
    run_project(
        vec![ScriptSource {
            path: "main.hks".into(),
            source: text.into(),
            namespace: None,
        }],
        &registry,
    )
}

fn run_expect_vm_err(text: &str) -> String {
    let registry = base_registry();
    run_project_result(
        vec![ScriptSource {
            path: "main.hks".into(),
            source: text.into(),
            namespace: None,
        }],
        &registry,
    )
    .expect_err("expected runtime VM error")
}

fn errors(text: &str) -> Vec<String> {
    compile_project(
        vec![ScriptSource {
            path: "main.hks".into(),
            source: text.into(),
            namespace: None,
        }],
        &base_registry().manifest(),
    )
    .expect_err("expected compile error")
    .into_iter()
    .map(|e| e.error.message)
    .collect()
}

fn project_errors(
    sources: Vec<ScriptSource>,
    manifest: &BuiltinManifest,
) -> Vec<String> {
    compile_project(sources, manifest)
        .expect_err("expected compile error")
        .into_iter()
        .map(|e| e.error.message)
        .collect()
}

#[test]
fn p0_01_witness_unification_never_specializes_rigid_caller_type_param() {
    let errs = errors(
        r#"
fn apply<A, F: Callable<(A,)>>(f: F, a: A) -> F.Output {
    f(a)
}

fn idInt(n: Int) -> Int { n }

fn bad<T>(x: T) -> Int {
    apply(idInt, x)
}

let result = bad("oops")
"#,
    );
    assert!(
        errs.iter().any(|e| e.contains("does not satisfy protocol `Callable`")),
        "expected Callable witness mismatch, got: {errs:?}"
    );

    // Same-name outer generic parameter `A` must also stay rigid.
    let errs_same_name = errors(
        r#"
fn apply<A, F: Callable<(A,)>>(f: F, a: A) -> F.Output {
    f(a)
}

fn idInt(n: Int) -> Int { n }

fn bad<A>(x: A) -> Int {
    apply(idInt, x)
}

let result = bad("oops")
"#,
    );
    assert!(
        errs_same_name
            .iter()
            .any(|e| e.contains("does not satisfy protocol `Callable`")),
        "expected Callable witness mismatch for same-name param, got: {errs_same_name:?}"
    );

    // Valid generic forwarding with matching witness bound still works.
    let out = run(
        r#"
fn apply<A, F: Callable<(A,)>>(f: F, a: A) -> F.Output {
    f(a)
}
fn forward<T, G: Callable<(T,)>>(g: G, x: T) -> G.Output {
    apply(g, x)
}
fn double(n: Int) -> Int { n * 2 }
observe(forward(double, 21))
"#,
    );
    assert_eq!(out, vec![Value::Int(42)]);
}

#[test]
fn p0_02_with_context_uses_fallthrough_tail_type_not_early_return() {
    let errs = errors(
        r#"
fn bad(flag: Bool) -> Int {
    withContext(1) {
        if flag { return 7 }
        "oops"
    }
}
let n: Int = bad(false)
"#,
    );
    assert!(
        !errs.is_empty(),
        "expected type mismatch for String tail in Int function"
    );
}

#[test]
fn p0_03_bytecode_version_bumped_and_rejects_v31() {
    assert_eq!(BYTECODE_VERSION, 33);
    let manifest = BuiltinManifest::new(Vec::<(String, BuiltinId)>::new());
    let mut code = compile_with_manifest(&parse_program("let s = \"hello\"").unwrap(), 1, &manifest)
        .expect("compile");
    assert_eq!(code.version, 33);
    code.version = 31;
    let err = Vm::new(code).expect_err("v31 bytecode must be rejected");
    let msg = format!("{err:?}");
    assert!(
        msg.contains("31") || msg.contains("Version") || msg.contains("version"),
        "expected version mismatch error, got: {msg}"
    );
}

#[test]
fn p1_01_mir_preserves_early_return_and_loop_exits_inside_with_context() {
    let out = run(
        r#"
fn retDirect() -> Int {
    return withContext(0) {
        return 7
    }
}

fn retNested() -> Int {
    return withContext(0) {
        withContext(1) {
            return 9
        }
    }
}

fn breakInside() -> Int {
    var count = 0
    while count < 5 {
        count += 1
        let _: Int = withContext(count) {
            if count == 3 {
                break
            }
            count
        }
    }
    count
}

fn continueInside() -> Int {
    var i = 0
    var sum = 0
    while i < 4 {
        i += 1
        let v: Int = withContext(i) {
            if i == 2 {
                continue
            }
            i
        }
        sum += v
    }
    sum
}

observe(retDirect())
observe(retNested())
observe(breakInside())
observe(continueInside())
"#,
    );
    assert_eq!(
        out,
        vec![Value::Int(7), Value::Int(9), Value::Int(3), Value::Int(8)]
    );
}

#[test]
fn p1_02_with_context_preserves_conditional_value_tails_and_one_armed_if_statements() {
    let out = run(
        r#"
let a: Int = withContext(0) {
    if true { 1 } else { 2 }
}
let b = withContext(0) {
    if false { 10 } else { 20 }
}
let opt: Int? = withContext(0) {
    if true { 30 } else { 40 }
}
var side = 0
withContext(0) {
    if true {
        side = 99
    }
}
observe(a)
observe(b)
observe(opt)
observe(side)
"#,
    );
    assert_eq!(
        out,
        vec![
            Value::Int(1),
            Value::Int(20),
            Value::Optional(Some(Box::new(Value::Int(30)))),
            Value::Int(99),
        ]
    );
}

#[test]
fn p1_03_and_p1_04_module_effects_context_shadowing_and_pure_with_context() {
    let mut registry = NativeRegistry::<Vec<Value>>::new();
    let tick = registry
        .register_raw_fn("tick", NativeEffect::Pure, |_, _| Ok(Value::Unit))
        .unwrap();
    registry
        .set_signature(
            tick,
            FunctionSignature {
                receiver: None,
                parameters: vec![],
                variadic: None,
                result: ScriptType::Unit,
                auto_bounds: Vec::new(),
            },
        )
        .unwrap();
    let pause = registry
        .register_raw_fn("pause", NativeEffect::Control, |_, _| Ok(Value::Unit))
        .unwrap();
    registry
        .set_signature(
            pause,
            FunctionSignature {
                receiver: None,
                parameters: vec![],
                variadic: None,
                result: ScriptType::Unit,
                auto_bounds: Vec::new(),
            },
        )
        .unwrap();

    // P1-03: context parameter shadowing pure native `tick` must be caught as indirect call.
    let errs = project_errors(
        vec![ScriptSource {
            path: "lib.hks".into(),
            source: r#"
fn suspendNow() {
    pause()
}

@:context(tick: () -> Unit)
fn invoke() {
    tick()
}

invoke(tick: suspendNow)
"#
            .into(),
            namespace: Some("lib".into()),
        }],
        &registry.manifest(),
    );
    assert!(
        errs.iter()
            .any(|e| e.contains("library initializer cannot execute control flow")),
        "expected forbidden initializer effect, got: {errs:?}"
    );

    // P1-04: pure `withContext` initializer in an explicitly namespaced library must be accepted.
    let out = run_project(
        vec![
            ScriptSource {
                path: "lib.hks".into(),
                source: r#"
global let answer = withContext(1) {
    42
}
"#
                .into(),
                namespace: Some("lib".into()),
            },
            ScriptSource {
                path: "main.hks".into(),
                source: r#"
let .{ answer } = @lib
observe(answer)
"#
                .into(),
                namespace: None,
            },
        ],
        &base_registry(),
    );
    assert_eq!(out, vec![Value::Int(42)]);
}

#[test]
fn p1_05_imported_and_static_context_functions_preserve_context_types_as_values() {
    let manifest = base_registry().manifest();
    let lib_src = r#"
@:context(n: Int)
global fn current() -> Int { n }

global struct S {}
extend S {
    @:context(n: Int)
    global fn stat() -> Int { n }
}
"#;

    // Imported and static `@:context` functions cannot drop their context requirement to plain `() -> Int` or `Function`.
    let errs1 = project_errors(
        vec![
            ScriptSource {
                path: "lib.hks".into(),
                source: lib_src.into(),
                namespace: Some("lib".into()),
            },
            ScriptSource {
                path: "main.hks".into(),
                source: r#"
let .{ current } = @lib
let p: () -> Int = current
"#
                .into(),
                namespace: None,
            },
        ],
        &manifest,
    );
    assert!(
        errs1.iter().any(|e| e.contains("expected")),
        "expected type mismatch when dropping context from imported @:context fn, got: {errs1:?}"
    );

    let errs2 = errors(
        r#"
struct S {}
extend S {
    @:context(n: Int)
    fn stat() -> Int { n }
}
let p: () -> Int = S.stat
"#,
    );
    assert!(
        errs2.iter().any(|e| e.contains("expected")),
        "expected type mismatch when dropping context from static @:context method, got: {errs2:?}"
    );

    // Calling a first-class imported or static `@:context` value outside `withContext` is still rejected.
    let errs3 = errors(
        r#"
struct S {}
extend S {
    @:context(n: Int)
    fn stat() -> Int { n }
}
let p = S.stat
p()
"#,
    );
    assert!(
        errs3.iter().any(|e| e.contains("missing required context")),
        "expected missing context when invoking first-class static @:context method, got: {errs3:?}"
    );

    // Inside a matching `withContext`, first-class imported & static `@:context` callables execute soundly.
    let out = run_project(
        vec![
            ScriptSource {
                path: "lib.hks".into(),
                source: lib_src.into(),
                namespace: Some("lib".into()),
            },
            ScriptSource {
                path: "main.hks".into(),
                source: r#"
let .{ current, S } = @lib
let p: @:context(Int) () -> Int = current
let q = S.stat
withContext(42) {
    observe(p())
    observe(q())
}
"#
                .into(),
                namespace: None,
            },
        ],
        &base_registry(),
    );
    assert_eq!(out, vec![Value::Int(42), Value::Int(42)]);
}

#[test]
fn p1_06_oversized_context_declaration_does_not_explode_diagnostics() {
    let params = (0..1024)
        .map(|i| format!("c{i}: Int"))
        .collect::<Vec<_>>()
        .join(", ");
    let src = format!("@:context({params})\nfn bad() {{}}\n");
    let errs = errors(&src);
    assert!(
        errs.iter()
            .any(|e| e.contains("too many `@:context` parameters")),
        "expected max context count diagnostic, got: {errs:?}"
    );
    assert!(
        errs.len() <= 5,
        "expected bounded diagnostics (no quadratic blowup), got {} errors",
        errs.len()
    );
}

#[test]
fn p1_07_non_tuple_callable_args_are_rejected_with_tuple_hint() {
    for src in [
        r#"
struct D {}
extend D: Callable<Int> {
    type Output = Int
    fn call(self, args: Int) -> Int { args }
}
"#,
        r#"
struct D {}
extend D: Callable<(Int)> {
    type Output = Int
    fn call(self, args: Int) -> Int { args }
}
"#,
        r#"
fn bad<F: Callable<Int>>(f: F) -> F.Output {
    f.call(1)
}
"#,
    ] {
        let errs = errors(src);
        assert!(
            errs.iter().any(|e| e.contains("Callable<(Int,)>")),
            "expected Callable<(Int,)> diagnostic for `{src}`, got: {errs:?}"
        );
    }

    // Tuple type alias is still allowed.
    let out = run(
        r#"
type Pair = (Int, Int)
struct Adder {}
extend Adder: Callable<Pair> {
    type Output = Int
    fn call(self, args: Pair) -> Int { args.0 + args.1 }
}
let a = Adder.{}
observe(a(3, 4))
"#,
    );
    assert_eq!(out, vec![Value::Int(7)]);
}

#[test]
fn p1_08_explicit_generic_arguments_work_with_assoc_output_parameters() {
    let out = run(
        r#"
struct D {}

extend D: Callable<()> {
    type Output = Int
    fn call(self, args: ()) -> Int { 1 }
}

fn useIt<F: Callable<()>>(f: F, x: F.Output) -> F.Output {
    x
}

observe(useIt<D>(D.{}, 42))
observe(useIt(D.{}, 99))
"#,
    );
    assert_eq!(out, vec![Value::Int(42), Value::Int(99)]);

    let errs = errors(
        r#"
struct D {}
extend D: Callable<()> {
    type Output = Int
    fn call(self, args: ()) -> Int { 1 }
}
fn useIt<F: Callable<()>>(f: F, x: F.Output) -> F.Output { x }
let bad = useIt<D>(D.{}, "nope")
"#,
    );
    assert!(
        !errs.is_empty() && errs.iter().all(|e| !e.contains("assoc#")),
        "expected clean type mismatch without assoc# leak, got: {errs:?}"
    );
}

#[test]
fn p1_09_protocol_mangling_distinguishes_nullable_union_grouping() {
    let out = run(
        r#"
fn both<F: Callable<((Int | String)?,)> + Callable<(Int | String?,)>>(f: F) {
    let a: (Int | String)? = null
    f(a)
}

struct Handler {}
extend Handler: Callable<((Int | String)?,)> {
    type Output = Int
    fn call(self, args: ((Int | String)?,)) -> Int { 1 }
}
extend Handler: Callable<(Int | String?,)> {
    type Output = Int
    fn call(self, args: (Int | String?,)) -> Int { 2 }
}

let h = Handler.{}
both(h)
let a: (Int | String)? = null
let b: Int | String? = 5
observe(h(a))
observe(h(b))
"#,
    );
    assert_eq!(out, vec![Value::Int(1), Value::Int(2)]);
}

#[test]
fn p1_10_duplicate_protocol_impls_across_equivalent_type_aliases_rejected() {
    let errs = errors(
        r#"
type N = Int
struct D {}

extend D: Callable<(N,)> {
    type Output = Int
    fn call(self, args: (N,)) -> Int { 1 }
}

extend D: Callable<(Int,)> {
    type Output = Int
    fn call(self, args: (Int,)) -> Int { 2 }
}
"#,
    );
    assert!(
        errs.iter()
            .any(|e| e.contains("duplicate protocol implementation")),
        "expected duplicate protocol implementation diagnostic, got: {errs:?}"
    );
}

#[test]
fn p1_11_caller_generic_named_args_avoids_capture() {
    let out = run(
        r#"
fn apply<Args, F: Callable<(Args,)>>(f: F, x: Args) -> F.Output {
    f(x)
}

fn inc(n: Int) -> Int { n + 1 }
observe(apply(inc, 41))
"#,
    );
    assert_eq!(out, vec![Value::Int(42)]);
}

#[test]
fn p1_12_generic_dot_call_uses_exact_match_precedence() {
    let out = run(
        r#"
struct Dual {}
extend Dual: Callable<(Int,)> {
    type Output = Int
    fn call(self, args: (Int,)) -> Int { 10 }
}
extend Dual: Callable<(Any,)> {
    type Output = Int
    fn call(self, args: (Any,)) -> Int { 20 }
}

fn useBoth<F: Callable<(Int,)> + Callable<(Any,)>>(f: F) {
    observe(f(1))
    observe(f.call((1,)))
}

useBoth(Dual.{})
"#,
    );
    assert_eq!(out, vec![Value::Int(10), Value::Int(10)]);
}

#[test]
fn p1_13_function_pointer_dot_call_preserves_receiver_before_arg_order() {
    let out = run(
        r#"
fn id(x: Int) -> Int { x }
fn unitFn() -> Int { 9 }

fn makeFn() -> (Int) -> Int {
    observe(1)
    id
}

fn pack() -> (Int,) {
    observe(2)
    (3,)
}

fn makeUnitFn() -> () -> Int {
    observe(10)
    unitFn
}

fn makeUnit() {
    observe(20)
}

observe(makeFn().call(pack()))
observe(makeUnitFn().call(makeUnit()))
"#,
    );
    assert_eq!(
        out,
        vec![
            Value::Int(1),
            Value::Int(2),
            Value::Int(3),
            Value::Int(10),
            Value::Int(20),
            Value::Int(9),
        ]
    );
}

#[test]
fn p1_14_multi_impl_binary_operators_select_matching_rhs() {
    let out = run(
        r#"
struct D {}

extend D: Add<Int> {
    type Output = Int
    fn add(self, rhs: Int) -> Int { 100 + rhs }
}

extend D: Add<String> {
    type Output = Int
    fn add(self, rhs: String) -> Int { 200 }
}

let d = D.{}
observe(d + 5)
observe(d + "x")
"#,
    );
    assert_eq!(out, vec![Value::Int(105), Value::Int(200)]);
}

#[test]
fn p1_15_tuple_patterns_over_any_enforce_runtime_shape_and_arity() {
    // Implicit tuple/unit destructuring of `Any` is rejected at compile time.
    for (src, expected) in [
        (
            "fn bad(a: Any) { let (_, _) = a }",
            "cannot destructure value of type Any with tuple pattern",
        ),
        (
            "fn bad(b: Any) { let (x, ()) = b }",
            "cannot destructure value of type Any with tuple pattern",
        ),
        (
            "fn bad(c: Any) { let () = c }",
            "cannot destructure value of type Any with unit pattern",
        ),
        (
            "fn bad(v: Any) -> Any { v.0 }",
            "cannot access tuple element `.0` on value of type Any",
        ),
    ] {
        let errs = errors(src);
        assert!(
            errs.iter().any(|e| e.contains(expected)),
            "for `{src}`, expected `{expected}`, got: {errs:?}"
        );
    }

    // Valid shapes with explicit `as!` narrowing succeed.
    let out = run(
        r#"
fn ok(a: Any, b: Any, c: Any) -> Any {
    let (_, _) = a as! (Any, Any)
    let (x, ()) = b as! (Any, ())
    let () = c as! ()
    x
}
observe(ok((1, 2), (7, ()), ()))
"#,
    );
    assert_eq!(out, vec![Value::Int(7)]);

    // Non-tuple with explicit cast fails at runtime.
    let _ = run_expect_vm_err(
        r#"
fn unpack(value: Any) {
    let (_, _) = value as! (Any, Any)
}
unpack(42)
"#,
    );

    // Wrong arity with explicit cast fails at runtime.
    let _ = run_expect_vm_err(
        r#"
fn first(value: Any) -> Any {
    let (x, _) = value as! (Any, Any)
    x
}
let _ = first((1,))
"#,
    );

    // Non-unit element in Unit slot fails at runtime.
    let _ = run_expect_vm_err(
        r#"
fn checkUnit(value: Any) {
    let (_, ()) = value as! (Any, ())
}
checkUnit((1, 2))
"#,
    );

    // Non-unit value in top-level Unit cast fails at runtime.
    let _ = run_expect_vm_err(
        r#"
fn checkTopUnit(value: Any) {
    let () = value as! ()
}
checkTopUnit(42)
"#,
    );
}

#[test]
fn p1_16_tuple_destructuring_runs_unit_statement_commit_hook() {
    let out = run(
        r#"
global var ticks = 0

@:statementCommit
fn onPair(p: (Int, Int)) {
    ticks += 1
}

let (x, y) = (1, 2)
let _ = (3, 4)
observe(x + y)
observe(ticks)
"#,
    );
    assert_eq!(out, vec![Value::Int(3), Value::Int(2)]);
}

#[test]
fn p2_01_literal_dollar_env_string_allowed_as_constant_default() {
    let out = run(
        r#"
fn literal(s: String = "${env.name}") -> String {
    s
}
observe(literal())
"#,
    );
    assert_eq!(out, vec![Value::String("${env.name}".into())]);
}

#[test]
fn p2_02_singleton_tuple_diagnostic_includes_trailing_comma() {
    let errs = errors(
        r#"
fn bad<F: Callable<(Int,)>>(f: F) {
    f()
}
"#,
    );
    assert!(
        errs.iter().any(|e| e.contains("(Int,)")),
        "expected `(Int,)` in diagnostic, got: {errs:?}"
    );
}

// ============================================================================
// Round 2 Astra High Remediation Regressions (R2-P0-01..03, R2-P1-01..07, R2-P2)
// ============================================================================

#[test]
fn r2_p0_01_populated_optional_any_cannot_forge_callable_or_other_optionals() {
    // Reproducer: populated Any? must NEVER implicitly coerce to arbitrary T? or callable T?.
    let errs = errors(
        r#"
@:context(n: Int)
fn current() -> Int { n }

let box: Any? = current
let p: ((Int) -> String)? = box
let wrong: String = p!(7)
"#,
    );
    assert!(
        !errs.is_empty(),
        "populated Any? must not coerce to ((Int) -> String)?"
    );

    // Populated Any? must not coerce to unrelated scalar optional either.
    let scalar_errs = errors(
        r#"
let box: Any? = 42
let s: String? = box
"#,
    );
    assert!(
        !scalar_errs.is_empty(),
        "populated Any? must not coerce to String?"
    );

    // Nested container: List<Any?> must not coerce to List<((Int) -> String)?>.
    let list_errs = errors(
        r#"
@:context(n: Int)
fn current() -> Int { n }

let xs: List<Any?> = [current]
let ys: List<((Int) -> String)?> = xs
"#,
    );
    assert!(
        !list_errs.is_empty(),
        "List<Any?> must not coerce to List<((Int) -> String)?>"
    );

    // Positive cases: untyped null, .none, Never?, and explicit checked runtime cast all work safely.
    let out = run(
        r#"
@:context(n: Int)
fn current() -> Int { n }

let p: ((Int) -> String)? = null
let q: Int? = .none
let empty: Never? = null
let fromNever: Int? = empty
let joined = if false { null } else { 7 }
let box: Any? = current
let narrowed = box as? (Int) -> String
observe(p == null)
observe(q == null)
observe(fromNever == null)
observe(joined ?: 0)
observe(narrowed == null)
"#,
    );
    assert_eq!(
        out,
        vec![
            Value::Bool(true),
            Value::Bool(true),
            Value::Bool(true),
            Value::Int(7),
            Value::Bool(true),
        ]
    );
}

#[test]
fn r2_p0_02_runtime_casts_and_type_tests_cannot_erase_context_requirements() {
    // 1. Direct forced cast to Function must fail at runtime.
    let err = run_project_result(
        vec![ScriptSource {
            path: "main.hks".into(),
            namespace: None,
            source: r#"
@:context(n: Int)
fn current() -> Int { n }
let f = current as! Function
let _ = f(7)
"#
            .into(),
        }],
        &base_registry(),
    )
    .expect_err("context-bearing function must not cast to Function");
    assert!(err.contains("CastFailed"), "expected CastFailed, got: {err}");

    // 2. Through Any -> Function / (Int) -> Int / wrong context / wrong return / container / optional.
    let out = run(
        r#"
@:context(n: Int)
fn current() -> Int { n }

struct S {}
extend S {
    @:context(n: Int)
    fn staticCurrent() -> Int { n }
}

fn plain(x: Int) -> Int { x + 1 }

let lam: @:context(Int) () -> Int = { current() * 2 }

let a1: Any = current
let a2: Any = S.staticCurrent
let a3: Any = lam
let aPlain: Any = plain

observe(a1 is Function)
observe((a1 as? Function) == null)
observe((a1 as? (Int) -> Int) == null)
observe((a1 as? @:context(String) () -> Int) == null)
observe((a1 as? @:context(Int) () -> String) == null)

let restored = a1 as! @:context(Int) () -> Int
observe(withContext(11) { restored() })

observe(a2 is Function)
observe((a2 as? Function) == null)
observe((a2 as? (Int) -> Int) == null)

observe(a3 is Function)
observe((a3 as? Function) == null)
observe((a3 as? (Int) -> Int) == null)
let restoredLam = a3 as! @:context(Int) () -> Int
observe(withContext(9) { restoredLam() })

let xs: List<Any> = [current]
observe((xs as? List<Function>) == null)

let optBox: Any? = current
observe((optBox as? Function) == null)

// Context-free functions still pass Function and exact callable casts.
observe(aPlain is Function)
let pFn = aPlain as! (Int) -> Int
observe(pFn(41))
observe((aPlain as? (String) -> Int) == null)
"#,
    );
    assert_eq!(
        out,
        vec![
            Value::Bool(false),
            Value::Bool(true),
            Value::Bool(true),
            Value::Bool(true),
            Value::Bool(true),
            Value::Int(11),
            Value::Bool(false),
            Value::Bool(true),
            Value::Bool(true),
            Value::Bool(false),
            Value::Bool(true),
            Value::Bool(true),
            Value::Int(18),
            Value::Bool(true),
            Value::Bool(true),
            Value::Bool(true),
            Value::Int(42),
            Value::Bool(true),
        ]
    );

    // 3. Cross-module imported, qualified, static, and Any-erased contextual callables.
    let lib = r#"
@:context(n: Int)
global fn current() -> Int { n }

global struct S {}
extend S {
    @:context(n: Int)
    global fn stat() -> Int { n }
}

global fn erased() -> Any { current }
global fn erasedLam() -> Any {
    let f: @:context(Int) () -> Int = { current() + 5 }
    f
}
"#;
    let main = r#"
let .{ current, S, erased, erasedLam } = @lib
let m = @lib

let aImp: Any = current
let aQual: Any = m.current
let aStat: Any = S.stat
let aErased = erased()
let aLam = erasedLam()

observe((aImp as? Function) == null)
observe((aQual as? Function) == null)
observe((aStat as? Function) == null)
observe((aErased as? Function) == null)
observe((aLam as? Function) == null)
observe((aErased as? (Int) -> Int) == null)
observe((aLam as? (Int) -> Int) == null)
observe(aErased is Function)
observe(aLam is Function)

let ok1 = aErased as! @:context(Int) () -> Int
let ok2 = aLam as! @:context(Int) () -> Int
observe(withContext(20) { ok1() + ok2() })
"#;
    let cross_out = run_project(
        vec![
            ScriptSource {
                path: "lib.hks".into(),
                namespace: Some("lib".into()),
                source: lib.into(),
            },
            ScriptSource {
                path: "main.hks".into(),
                namespace: None,
                source: main.into(),
            },
        ],
        &base_registry(),
    );
    assert_eq!(
        cross_out,
        vec![
            Value::Bool(true),
            Value::Bool(true),
            Value::Bool(true),
            Value::Bool(true),
            Value::Bool(true),
            Value::Bool(true),
            Value::Bool(true),
            Value::Bool(false),
            Value::Bool(false),
            Value::Int(45),
        ]
    );
}

#[test]
fn r2_p0_03_forwarded_associated_types_still_validate_arguments() {
    // Explicit forwarding with bad scalar argument.
    let explicit_errs = errors(
        r#"
fn useIt<F: Callable<()>>(f: F, x: F.Output) -> F.Output { x }
fn bad<G: Callable<()>>(g: G) -> G.Output {
    useIt<G>(g, "oops")
}
"#,
    );
    assert!(
        !explicit_errs.is_empty(),
        "forwarded associated type must not skip argument validation (explicit)"
    );

    // Inferred forwarding with bad scalar argument.
    let inferred_errs = errors(
        r#"
fn useIt<F: Callable<()>>(f: F, x: F.Output) -> F.Output { x }
fn bad<G: Callable<()>>(g: G) -> G.Output {
    useIt(g, "oops")
}
"#,
    );
    assert!(
        !inferred_errs.is_empty(),
        "forwarded associated type must not skip argument validation (inferred)"
    );

    // Same-name generic parameter forwarding with bad argument.
    let same_name_errs = errors(
        r#"
fn useIt<F: Callable<()>>(f: F, x: F.Output) -> F.Output { x }
fn bad<F: Callable<()>>(f: F) -> F.Output {
    useIt<F>(f, "oops")
}
"#,
    );
    assert!(
        !same_name_errs.is_empty(),
        "same-name forwarded associated type must still validate arguments"
    );

    // Composite tuple & callable arguments containing forwarded associated types.
    let composite_errs = errors(
        r#"
fn usePair<F: Callable<()>>(f: F, pair: (F.Output, Int)) -> F.Output { pair.0 }
fn badPair<G: Callable<()>>(g: G) -> G.Output {
    usePair<G>(g, ("oops", 1))
}
"#,
    );
    assert!(
        !composite_errs.is_empty(),
        "composite tuple with forwarded associated type must be validated"
    );

    let callable_errs = errors(
        r#"
fn useCb<F: Callable<()>>(f: F, cb: () -> F.Output) -> F.Output { cb() }
fn badCb<G: Callable<()>>(g: G) -> G.Output {
    useCb<G>(g, { "oops" })
}
"#,
    );
    assert!(
        !callable_errs.is_empty(),
        "callable argument with forwarded associated type must be validated"
    );

    // Valid explicit and inferred forwarding continue to compile and run cleanly.
    let out = run(
        r#"
fn useIt<F: Callable<()>>(f: F, x: F.Output) -> F.Output { x }
fn goodExplicit<G: Callable<()>>(g: G, x: G.Output) -> G.Output { useIt<G>(g, x) }
fn goodInferred<G: Callable<()>>(g: G, x: G.Output) -> G.Output { useIt(g, x) }
fn goodSameName<F: Callable<()>>(f: F, x: F.Output) -> F.Output { useIt(f, x) }
fn one() -> Int { 1 }
observe(goodExplicit(one, 10))
observe(goodInferred(one, 20))
observe(goodSameName(one, 30))
"#,
    );
    assert_eq!(out, vec![Value::Int(10), Value::Int(20), Value::Int(30)]);
}

#[test]
fn r2_p1_01_mir_terminating_inline_with_context_in_short_circuit_while_and_dynamic_callee() {
    let out = run(
        r#"
fn scAnd(flag: Bool) -> Bool {
    flag && (withContext(0) { return true })
}

fn scOr(flag: Bool) -> Bool {
    flag || (withContext(0) { return false })
}

fn whileCond() -> Int {
    while (withContext(0) { return 42 }) {
        observe(999)
    }
    0
}

fn dynCallee() -> Int {
    let f: () -> Int = withContext(0) { return 77 }
    f()
}

fn dynCalleeInline() -> Int {
    (withContext(0) { return 88 } as () -> Int)()
}

observe(scAnd(false))
observe(scAnd(true))
observe(scOr(true))
observe(scOr(false))
observe(whileCond())
observe(dynCallee())
observe(dynCalleeInline())
"#,
    );
    assert_eq!(
        out,
        vec![
            Value::Bool(false),
            Value::Bool(true),
            Value::Bool(true),
            Value::Bool(false),
            Value::Int(42),
            Value::Int(77),
            Value::Int(88),
        ]
    );
}

#[test]
fn r2_p1_02_explicit_context_overrides_preserve_source_evaluation_order() {
    let out = run(
        r#"
fn mark(x: Int) -> Int {
    observe(x)
    x
}

fn markStr(s: String) -> String {
    observe(s)
    s
}

@:context(n: Int)
fn f(x: Int) -> Int { n * 10 + x }

@:context(a: Int, b: String)
fn g(x: Int) -> String { f"{a}:{b}:{x}" }

struct R { tag: Int }
extend R {
    @:context(n: Int)
    fn m(self, x: Int) -> Int { self.tag * 100 + n * 10 + x }
}
fn makeR() -> R {
    observe(10)
    R.{ tag: 1 }
}

let r1 = f(mark(1), n: mark(2))
let r2 = g(mark(3), b: markStr("b"), a: mark(5))
let r3 = makeR().m(mark(20), n: mark(30))
observe(r1)
observe(r2)
observe(r3)
"#,
    );
    assert_eq!(
        out,
        vec![
            Value::Int(1),
            Value::Int(2),
            Value::Int(3),
            Value::String("b".into()),
            Value::Int(5),
            Value::Int(10),
            Value::Int(20),
            Value::Int(30),
            Value::Int(21),
            Value::String("5:b:3".into()),
            Value::Int(420),
        ]
    );
}

#[test]
fn r2_p1_03_context_permutation_uses_exact_first_bipartite_and_rejects_ambiguity() {
    let out = run(
        r#"
@:context(a: Any, i: Int)
fn f() -> Int { i }

let g: @:context(Int, Any) () -> Int = f
let anyVal: Any = "hi"
observe(withContext(42, anyVal) { g() })

@:context(i: Int, s: String)
fn show() -> Int { i }

fn pick<T>(cb: @:context(T, Int) () -> Int) -> T? { null }
let picked: String? = pick(show)
observe(picked == null)
"#,
    );
    assert_eq!(out, vec![Value::Int(42), Value::Bool(true)]);

    // Ambiguous overlapping context REORDERING (identity does not match; after exact Bool,
    // remaining {Any, Int | String} vs {Int, String} admits two distinct valid permutations)
    // must be rejected rather than silently picking an arbitrary swap.
    let amb_errs = errors(
        r#"
@:context(flag: Bool, a: Any, b: Int | String)
fn amb() -> Int { 1 }
let g: @:context(Int, String, Bool) () -> Int = amb
"#,
    );
    assert!(
        !amb_errs.is_empty(),
        "ambiguous overlapping context permutation must be rejected"
    );
}

#[test]
fn r2_p1_04_receiver_and_ordinary_callable_signatures_invalidate_incremental_cache() {
    let manifest = BuiltinManifest::new(Vec::<(String, BuiltinId)>::new());
    let mut cache = hiraku_script::project::IncrementalProjectCache::new();

    let v1 = vec![
        ScriptSource {
            path: "lib.hks".into(),
            namespace: Some("lib".into()),
            source: "global fn take(f: @:context(String) Int.() -> Int) {}".into(),
        },
        ScriptSource {
            path: "main.hks".into(),
            namespace: None,
            source: r#"
let .{ take } = @lib
let f: @:context(String) Int.() -> Int = { self + 1 }
take(f)
"#
            .into(),
        },
    ];
    hiraku_script::project::compile_project_incremental(v1, &manifest, &mut cache)
        .expect("v1 compiles cleanly");

    // Change exported signature from receiver callable to ordinary callable with same types.
    let v2 = vec![
        ScriptSource {
            path: "lib.hks".into(),
            namespace: Some("lib".into()),
            source: "global fn take(f: @:context(String) (Int) -> Int) {}".into(),
        },
        ScriptSource {
            path: "main.hks".into(),
            namespace: None,
            source: r#"
let .{ take } = @lib
let f: @:context(String) Int.() -> Int = { self + 1 }
take(f)
"#
            .into(),
        },
    ];
    let err = hiraku_script::project::compile_project_incremental(v2, &manifest, &mut cache)
        .expect_err("changing receiver callable to ordinary callable must invalidate main.hks and fail typecheck");
    assert!(
        err.iter().any(|e| e.path == "main.hks"),
        "expected main.hks to be recompiled and fail, got: {err:?}"
    );
}

#[test]
fn r2_p1_05_callable_positional_binary_serde_and_const_value_legacy_ordinals() {
    use hiraku_script::call_binding::ConstValue;
    use hiraku_script::SymbolId;
    use serde::{Deserialize, Serialize};

    // All 4 combinations of (contexts empty/non-empty) x (receiver None/Some) must round-trip
    // through BOTH BHSON (non-human-readable binary) and HSON (human-readable).
    let combos = [
        ScriptType::Callable {
            contexts: vec![],
            receiver: None,
            parameters: vec![ScriptType::Int],
            result: Box::new(ScriptType::String),
        },
        ScriptType::Callable {
            contexts: vec![ScriptType::Bool],
            receiver: None,
            parameters: vec![ScriptType::Int],
            result: Box::new(ScriptType::String),
        },
        ScriptType::Callable {
            contexts: vec![],
            receiver: Some(Box::new(ScriptType::Float)),
            parameters: vec![ScriptType::Int],
            result: Box::new(ScriptType::String),
        },
        ScriptType::Callable {
            contexts: vec![ScriptType::Bool, ScriptType::Named(SymbolId(2))],
            receiver: Some(Box::new(ScriptType::Float)),
            parameters: vec![ScriptType::Int],
            result: Box::new(ScriptType::String),
        },
    ];
    for ty in &combos {
        let bin = hiraku_script::bhson::to_vec(ty).expect("bhson encode");
        let decoded_bin: ScriptType = hiraku_script::bhson::from_slice(&bin).expect("bhson decode");
        assert_eq!(&decoded_bin, ty);

        let text = hiraku_script::hson::to_value(ty).expect("hson encode");
        let decoded_text: ScriptType =
            hiraku_script::hson::from_value(text).expect("hson decode");
        assert_eq!(&decoded_text, ty);
    }

    // Minimal positional-only serde check: serialize_struct_variant must emit all 4 fields in order
    // (contexts, Option<receiver>, parameters, result) when is_human_readable() == false.
    struct FieldCountProbe {
        fields: Vec<(&'static str, bool)>,
    }
    impl serde::ser::SerializeStructVariant for &mut FieldCountProbe {
        type Ok = ();
        type Error = serde::de::value::Error;
        fn serialize_field<T: ?Sized + Serialize>(
            &mut self,
            key: &'static str,
            _value: &T,
        ) -> Result<(), Self::Error> {
            self.fields.push((key, true));
            Ok(())
        }
        fn end(self) -> Result<Self::Ok, Self::Error> {
            Ok(())
        }
    }
    struct BinaryProbe<'a>(&'a mut FieldCountProbe);
    impl<'a> serde::Serializer for BinaryProbe<'a> {
        type Ok = ();
        type Error = serde::de::value::Error;
        type SerializeSeq = serde::ser::Impossible<(), Self::Error>;
        type SerializeTuple = serde::ser::Impossible<(), Self::Error>;
        type SerializeTupleStruct = serde::ser::Impossible<(), Self::Error>;
        type SerializeTupleVariant = serde::ser::Impossible<(), Self::Error>;
        type SerializeMap = serde::ser::Impossible<(), Self::Error>;
        type SerializeStruct = serde::ser::Impossible<(), Self::Error>;
        type SerializeStructVariant = &'a mut FieldCountProbe;
        fn is_human_readable(&self) -> bool {
            false
        }
        fn serialize_struct_variant(
            self,
            _name: &'static str,
            _variant_index: u32,
            _variant: &'static str,
            len: usize,
        ) -> Result<Self::SerializeStructVariant, Self::Error> {
            assert_eq!(len, 4, "non-human-readable Callable must always emit 4 positional fields");
            Ok(self.0)
        }
        fn serialize_bool(self, _: bool) -> Result<(), Self::Error> { unreachable!() }
        fn serialize_i8(self, _: i8) -> Result<(), Self::Error> { unreachable!() }
        fn serialize_i16(self, _: i16) -> Result<(), Self::Error> { unreachable!() }
        fn serialize_i32(self, _: i32) -> Result<(), Self::Error> { unreachable!() }
        fn serialize_i64(self, _: i64) -> Result<(), Self::Error> { unreachable!() }
        fn serialize_u8(self, _: u8) -> Result<(), Self::Error> { unreachable!() }
        fn serialize_u16(self, _: u16) -> Result<(), Self::Error> { unreachable!() }
        fn serialize_u32(self, _: u32) -> Result<(), Self::Error> { unreachable!() }
        fn serialize_u64(self, _: u64) -> Result<(), Self::Error> { unreachable!() }
        fn serialize_f32(self, _: f32) -> Result<(), Self::Error> { unreachable!() }
        fn serialize_f64(self, _: f64) -> Result<(), Self::Error> { unreachable!() }
        fn serialize_char(self, _: char) -> Result<(), Self::Error> { unreachable!() }
        fn serialize_str(self, _: &str) -> Result<(), Self::Error> { unreachable!() }
        fn serialize_bytes(self, _: &[u8]) -> Result<(), Self::Error> { unreachable!() }
        fn serialize_none(self) -> Result<(), Self::Error> { unreachable!() }
        fn serialize_some<T: ?Sized + Serialize>(self, _: &T) -> Result<(), Self::Error> { unreachable!() }
        fn serialize_unit(self) -> Result<(), Self::Error> { unreachable!() }
        fn serialize_unit_struct(self, _: &'static str) -> Result<(), Self::Error> { unreachable!() }
        fn serialize_unit_variant(self, _: &'static str, _: u32, _: &'static str) -> Result<(), Self::Error> { unreachable!() }
        fn serialize_newtype_struct<T: ?Sized + Serialize>(self, _: &'static str, _: &T) -> Result<(), Self::Error> { unreachable!() }
        fn serialize_newtype_variant<T: ?Sized + Serialize>(self, _: &'static str, _: u32, _: &'static str, _: &T) -> Result<(), Self::Error> { unreachable!() }
        fn serialize_seq(self, _: Option<usize>) -> Result<Self::SerializeSeq, Self::Error> { unreachable!() }
        fn serialize_tuple(self, _: usize) -> Result<Self::SerializeTuple, Self::Error> { unreachable!() }
        fn serialize_tuple_struct(self, _: &'static str, _: usize) -> Result<Self::SerializeTupleStruct, Self::Error> { unreachable!() }
        fn serialize_tuple_variant(self, _: &'static str, _: u32, _: &'static str, _: usize) -> Result<Self::SerializeTupleVariant, Self::Error> { unreachable!() }
        fn serialize_map(self, _: Option<usize>) -> Result<Self::SerializeMap, Self::Error> { unreachable!() }
        fn serialize_struct(self, _: &'static str, _: usize) -> Result<Self::SerializeStruct, Self::Error> { unreachable!() }
    }
    for ty in &combos {
        let mut probe = FieldCountProbe { fields: Vec::new() };
        ty.serialize(BinaryProbe(&mut probe)).expect("probe serialize");
        let names: Vec<&str> = probe.fields.iter().map(|(k, _)| *k).collect();
        assert_eq!(names, vec!["contexts", "receiver", "parameters", "result"]);
    }

    // ConstValue legacy ordinal preservation: String MUST remain ordinal 8, EnumUnit ordinal 9,
    // and retired Percent ordinal 6 MUST be rejected cleanly!
    struct OrdinalCheck(u32);
    impl serde::de::EnumAccess<'static> for OrdinalCheck {
        type Error = serde::de::value::Error;
        type Variant = Self;
        fn variant_seed<V: serde::de::DeserializeSeed<'static>>(
            self,
            seed: V,
        ) -> Result<(V::Value, Self::Variant), Self::Error> {
            let v = seed.deserialize(serde::de::value::U32Deserializer::new(self.0))?;
            Ok((v, self))
        }
    }
    impl serde::de::VariantAccess<'static> for OrdinalCheck {
        type Error = serde::de::value::Error;
        fn unit_variant(self) -> Result<(), Self::Error> { Ok(()) }
        fn newtype_variant_seed<T: serde::de::DeserializeSeed<'static>>(
            self,
            seed: T,
        ) -> Result<T::Value, Self::Error> {
            seed.deserialize(serde::de::value::BorrowedStrDeserializer::new("hello"))
        }
        fn tuple_variant<V: serde::de::Visitor<'static>>(self, _: usize, _: V) -> Result<V::Value, Self::Error> { unreachable!() }
        fn struct_variant<V: serde::de::Visitor<'static>>(self, _: &'static [&'static str], _: V) -> Result<V::Value, Self::Error> { unreachable!() }
    }

    let decoded_str =
        ConstValue::deserialize(serde::de::value::EnumAccessDeserializer::new(OrdinalCheck(8)))
            .expect("legacy ordinal 8 must decode as ConstValue::String");
    assert_eq!(decoded_str, ConstValue::String("hello".into()));

    let decoded_enum =
        ConstValue::deserialize(serde::de::value::EnumAccessDeserializer::new(OrdinalCheck(9)))
            .expect("ordinal 9 must decode as ConstValue::EnumUnit");
    assert_eq!(decoded_enum, ConstValue::EnumUnit("hello".into()));

    let err_percent =
        ConstValue::deserialize(serde::de::value::EnumAccessDeserializer::new(OrdinalCheck(6)))
            .expect_err("retired ordinal 6 (Percent) must be rejected");
    assert!(
        err_percent.to_string().contains("Percent"),
        "expected Percent error, got: {err_percent}"
    );
}

#[test]
fn r2_p1_06_and_p2_07_module_effects_tuple_commit_native_with_context_and_override_arity() {
    let mut registry = base_registry();
    let pause = registry
        .register_raw_fn("pause", NativeEffect::Control, |_, _| Ok(Value::Unit))
        .unwrap();
    registry
        .set_signature(
            pause,
            FunctionSignature {
                receiver: None,
                parameters: vec![],
                variadic: None,
                result: ScriptType::Unit,
                auto_bounds: Vec::new(),
            },
        )
        .unwrap();
    let fake_with_ctx = registry
        .register_raw_fn("withContext", NativeEffect::Pure, |_, _| Ok(Value::Unit))
        .unwrap();
    registry
        .set_signature(
            fake_with_ctx,
            FunctionSignature {
                receiver: None,
                parameters: vec![ScriptType::Int, ScriptType::Function],
                variadic: None,
                result: ScriptType::Unit,
                auto_bounds: Vec::new(),
            },
        )
        .unwrap();

    // R2-P1-06 case 1: @:statementCommit on LetTuple with control effect MUST be rejected in library!
    let tuple_commit_err = compile_project(
        vec![ScriptSource {
            path: "lib.hks".into(),
            namespace: Some("lib".into()),
            source: r#"
@:statementCommit
fn onPair(p: (Int, Int)) {
    pause()
}

let (_, _) = (1, 2)
"#
            .into(),
        }],
        &registry.manifest(),
    );
    assert!(
        tuple_commit_err.is_err(),
        "library LetTuple firing a control @:statementCommit hook must be rejected"
    );

    // R2-P1-06 case 2: native named `withContext` must not blind effect analysis to eager body!
    let native_wc_err = compile_project(
        vec![ScriptSource {
            path: "lib.hks".into(),
            namespace: Some("lib".into()),
            source: r#"
withContext(1) {
    pause()
}
"#
            .into(),
        }],
        &registry.manifest(),
    );
    assert!(
        native_wc_err.is_err(),
        "eager withContext body calling pause() must be rejected even when a pure native named withContext exists"
    );

    // R2-P2-07: context override on trailing-callable pure initializer must NOT be rejected as unknown indirect call!
    let override_ok = compile_project(
        vec![ScriptSource {
            path: "lib.hks".into(),
            namespace: Some("lib".into()),
            source: r#"
@:context(n: Int)
fn ignore(cb: () -> Unit) {}

ignore(n: 1) {}
"#
            .into(),
        }],
        &registry.manifest(),
    );
    assert!(
        override_ok.is_ok(),
        "pure library initializer with context override and trailing callable must succeed: {:?}",
        override_ok.err()
    );
}

#[test]
fn r2_p1_07_duplicate_alias_equivalent_imported_and_local_protocol_conformances_rejected() {
    let manifest = BuiltinManifest::new(Vec::<(String, BuiltinId)>::new());

    // Local + imported duplicate via type alias (unused!).
    let res = compile_project(
        vec![
            ScriptSource {
                path: "lib.hks".into(),
                namespace: Some("lib".into()),
                source: r#"
global struct D {}

extend D: Callable<(Int,)> {
    type Output = Int
    global fn call(self, args: (Int,)) -> Int { 1 }
}
"#
                .into(),
            },
            ScriptSource {
                path: "main.hks".into(),
                namespace: None,
                source: r#"
let .{ D } = @lib
type N = Int

extend D: Callable<(N,)> {
    type Output = Int
    fn call(self, args: (N,)) -> Int { 2 }
}
"#
                .into(),
            },
        ],
        &manifest,
    );
    assert!(
        res.is_err(),
        "duplicate alias-equivalent local + imported protocol conformance must be rejected"
    );

    // Two different imported libraries providing alias-equivalent conformances for the same type.
    let two_libs = compile_project(
        vec![
            ScriptSource {
                path: "types.hks".into(),
                namespace: Some("types".into()),
                source: "global struct D {}".into(),
            },
            ScriptSource {
                path: "impl_a.hks".into(),
                namespace: Some("impl_a".into()),
                source: r#"
let .{ D } = @types
global fn markA() -> Int { 1 }
extend D: Callable<(Int,)> {
    type Output = Int
    global fn call(self, args: (Int,)) -> Int { 1 }
}
"#
                .into(),
            },
            ScriptSource {
                path: "impl_b.hks".into(),
                namespace: Some("impl_b".into()),
                source: r#"
let .{ D } = @types
type N = Int
global fn markB() -> Int { 2 }
extend D: Callable<(N,)> {
    type Output = Int
    global fn call(self, args: (N,)) -> Int { 2 }
}
"#
                .into(),
            },
            ScriptSource {
                path: "main.hks".into(),
                namespace: None,
                source: r#"
let .{ D } = @types
let .{ markA } = @impl_a
let .{ markB } = @impl_b
let _ = markA() + markB()
let _d = D.{}
"#
                .into(),
            },
        ],
        &manifest,
    );
    assert!(
        two_libs.is_err(),
        "duplicate alias-equivalent conformances from two imported libraries must be rejected"
    );
}

#[test]
fn r2_p2_01_nested_parenthesized_context_attribute_is_rejected() {
    let parsed = parse_program(
        r#"
let f: @:context(Int) (@:context(String) () -> Int) = { 1 }
"#,
    );
    assert!(
        parsed.is_err(),
        "nested parenthesized @:context(...) must be rejected instead of overwriting"
    );
}

#[test]
fn r2_p2_02_callable_never_is_rejected() {
    let errs = errors(
        r#"
struct D {}
extend D: Callable<Never> {
    type Output = Int
    fn call(self, args: Never) -> Int { 1 }
}
"#,
    );
    assert!(
        !errs.is_empty(),
        "extend D: Callable<Never> must be rejected"
    );
}

#[test]
fn r2_p2_03_any_tuple_destructuring_consistent_between_wildcards_and_bindings() {
    // Both wildcard and binding tuple patterns on `Any` are consistently rejected at compile time.
    for src in [
        "fn f(v: Any) { let (_, _) = v }",
        "fn f(v: Any) -> Any { let (a, _) = v\na }",
    ] {
        let errs = errors(src);
        assert!(
            errs.iter()
                .any(|e| e.contains("cannot destructure value of type Any with tuple pattern")),
            "expected compile error for `{src}`, got: {errs:?}"
        );
    }

    // With explicit `as! (Any, Any)`, both wildcard and binding destructuring succeed consistently.
    let out = run(
        r#"
fn testWildcardAndBinding(v: Any) -> Int {
    let (_, _) = v as! (Any, Any)
    let (a, b) = v as! (Any, Any)
    (a as! Int) + (b as! Int)
}

let x: (Int, Int)? = (10, 32)
observe(testWildcardAndBinding(x))
"#,
    );
    assert_eq!(out, vec![Value::Int(42)]);
}

#[test]
fn recursive_structs_local_nested_mutual_multi_field_and_auto_protocols() {
    let out = run(
        r#"
struct Node { value: Int, next: Node? = null }
extend Node {
    fn sum(self) -> Int {
        if self.next != null {
            self.value + self.next!.sum()
        } else {
            self.value
        }
    }
}

struct BareNode { next: BareNode? }
let bare = BareNode.{ next: null }
let bare2 = BareNode.{ next: BareNode.{ next: null } }

var localVar = Node.{ value: 10, next: null }
localVar.next = Node.{ value: 20, next: .{ value: 30 } }

fn buildChain() -> Node {
    let tail = Node.{ value: 3 }
    let mid = Node.{ value: 2, next: tail }
    Node.{ value: 1, next: mid }
}
let chain = buildChain()

// Mutually recursive structs
struct Even { value: Int, next: Odd? }
struct Odd { value: Int, next: Even? }
let o = Odd.{ value: 2, next: null }
let e = Even.{ value: 1, next: o }
let deep = Even.{ value: 1, next: Odd.{ value: 2, next: Even.{ value: 3, next: null } } }

// Multi-field binary tree
struct Tree { value: Int, left: Tree? = null, right: Tree? = null }
let root = Tree.{ value: 10, left: Tree.{ value: 5 }, right: Tree.{ value: 15 } }

// List-recursive struct
struct Branch { label: String, children: List<Branch> }
let branch = Branch.{ label: "root", children: [Branch.{ label: "leaf", children: [] }] }

// Generic recursive struct
struct Chain<T> { head: T, tail: Chain<T>? = null }
let genericChain: Chain<Int> = .{ head: 7, tail: .{ head: 8 } }

// Auto protocols on recursive struct
let blank = default<Node>()
let encoded = serialize(chain)
let decoded: Node = deserialize(encoded)
std.testing.assertEquals(decoded, chain)
std.testing.assertEquals(branch.children, [Branch.{ label: "leaf", children: [] }])

observe(bare.next == null)
observe(bare2.next != null && bare2.next!.next == null)
observe(localVar.sum())
observe(chain.sum())
observe(e.next!.value)
observe(deep.next!.next!.value)
observe(root.left!.value + root.value + root.right!.value)
observe(branch.label)
observe(genericChain.head + genericChain.tail!.head)
observe(blank.value == 0 && blank.next == null)
observe(decoded.sum())
"#,
    );
    assert_eq!(
        out,
        vec![
            Value::Bool(true),
            Value::Bool(true),
            Value::Int(60),
            Value::Int(6),
            Value::Int(2),
            Value::Int(3),
            Value::Int(30),
            Value::String("root".into()),
            Value::Int(15),
            Value::Bool(true),
            Value::Int(6),
        ]
    );
}

#[test]
fn illegal_recursive_type_aliases_and_direct_unboxed_structs_still_rejected() {
    for source in [
        "type Bad = Bad\nlet x: Bad = 1",
        "type BadOpt = BadOpt?\nlet x: BadOpt = null",
        "type MutualA = MutualB\ntype MutualB = MutualA\nlet x: MutualA = 1",
        "struct DirectBad { next: DirectBad }\nlet x: DirectBad? = null",
        "struct DirectA { b: DirectB }\nstruct DirectB { a: DirectA }\nlet x: DirectA? = null",
        "struct TupleBad { pair: (Int, TupleBad) }\nlet x: TupleBad? = null",
    ] {
        let errs = errors(source);
        assert!(
            errs.iter().any(|e| e.contains("requires an indirection type")),
            "expected recursive indirection error for `{source}`, got: {errs:?}"
        );
    }

    // Ensure direct unboxed struct literal reports the error once, not duplicated.
    let direct_lit_errs = errors("struct DirectBad { next: DirectBad }\nlet x = DirectBad.{ next: null }");
    let rec_count = direct_lit_errs
        .iter()
        .filter(|e| e.contains("requires an indirection type"))
        .count();
    assert_eq!(
        rec_count, 1,
        "expected exactly one recursive error for DirectBad literal, got: {direct_lit_errs:?}"
    );
}

#[test]
fn expected_result_containing_any_does_not_widen_concrete_generic_arguments() {
    let out = run(
        r#"
fn copy<T: Serialize>(x: T) -> T { x }
fn identity<T>(x: T) -> T { x }
fn makeEmpty<T>() -> List<T> { default() }
fn makeNull<T>() -> T? { null }
fn takeAnyList(xs: List<Any>) -> Bool { xs == [1, 2, 3] }
fn makePair<A: Serialize, B: Serialize>(a: A, b: B) -> (A, B) { (a, b) }
fn pairDefault<A: Default, B: Serialize>(b: B) -> (A, B) { (default(), b) }
struct Box<T> { value: T }
fn box<T>(x: T) -> Box<T> { Box.{ value: x } }

let n: Int? = null
let present: Int? = 7
std.testing.assertNull(copy(n))
std.testing.assertEquals(copy(42), 42)
std.testing.assertNotNull(copy(present))

let anyOpt: Any? = copy(n)
let anyListMatch = takeAnyList(copy([1, 2, 3]))
let pair: (Int, Any) = makePair(1, "ok")
let partialPair: (Int, Any) = pairDefault("hi")

// Return-type-only and contextual generic inference preserved
let defOpt: Int? = default()
let emptyInts: List<Int> = makeEmpty()
let widenedFloat: Float = identity(3)
let fallbackAnyOpt: Any? = makeNull()
let anyBox: Box<Any> = box(42)

observe(anyOpt == null)
observe(anyListMatch)
observe(pair.0)
observe(partialPair.0)
observe(defOpt == null)
observe(emptyInts == [])
observe(widenedFloat)
observe(fallbackAnyOpt == null)
observe(anyBox.value)
"#,
    );
    assert_eq!(
        out,
        vec![
            Value::Bool(true),
            Value::Bool(true),
            Value::Int(1),
            Value::Int(0),
            Value::Bool(true),
            Value::Bool(true),
            Value::Number(3.0),
            Value::Bool(true),
            Value::Int(42),
        ]
    );

    // Genuinely passing an Any value to T: Serialize must still fail.
    let errs = errors(
        r#"
fn copy<T: Serialize>(x: T) -> T { x }
let dynVal: Any = 42
let _ = copy(dynVal)
"#,
    );
    assert!(
        errs.iter()
            .any(|e| e.contains("does not satisfy auto protocol `Serialize`")),
        "passing Any to T: Serialize must still fail, got: {errs:?}"
    );
}

#[test]
fn union_member_access_rejects_unnarrowed_and_allows_common_or_narrowed_fields() {
    // 1. Unnarrowed union field reads where any arm lacks the field must fail
    //    even without a return type annotation.
    for source in [
        "struct Token { id: Int }\nfn inspect(v: Token | String) { let x = v.id }",
        "struct Token { id: Int }\nfn id(v: Token | String) -> Int { v.id }",
        "struct Token { id: Int }\nfn safe_id(v: (Token | String)?) { let x = v?.id }",
        "struct A { id: Int }\nstruct B { name: String }\nfn read(v: A | B) { let x = v.id }",
    ] {
        let errs = errors(source);
        assert!(
            errs.iter().any(|e| {
                e.contains("cannot access member `id` on union type")
                    && e.contains("narrow with `is` or `when` first")
            }),
            "expected unnarrowed union member read error for `{source}`, got: {errs:?}"
        );
    }

    // 2. Unnarrowed union member assignment must reject missing fields and
    //    incompatible field types across arms.
    let missing_assign_errs = errors(
        "struct Token { id: Int }\nfn set_id(v: Token | String) { v.id = 1 }",
    );
    assert!(
        missing_assign_errs.iter().any(|e| {
            e.contains("cannot assign member `id` on union type")
                && e.contains("narrow with `is` or `when` first")
        }),
        "expected unnarrowed union member assign error, got: {missing_assign_errs:?}"
    );

    let incompatible_assign_errs = errors(
        "struct A { id: Int }\nstruct B { id: String }\nfn set_id(v: A | B) { v.id = 1 }",
    );
    assert!(
        incompatible_assign_errs.iter().any(|e| {
            e.contains("cannot assign member `id` on union type")
                && e.contains("incompatible field types")
        }),
        "expected incompatible union member assign error, got: {incompatible_assign_errs:?}"
    );

    let wrong_rhs_assign_errs = errors(
        "struct A { id: Int }\nstruct B { id: Int }\nfn set_id(v: A | B) { v.id = \"bad\" }",
    );
    assert!(
        wrong_rhs_assign_errs
            .iter()
            .any(|e| e.contains("expected Int, got String")),
        "expected type mismatch when assigning wrong type to common union field, got: {wrong_rhs_assign_errs:?}"
    );

    // 3. Sound common-field read, common-field assignment, safe common-field read,
    //    and narrowed read/assignment via `is` and `when` must all compile and run.
    let out = run(
        r#"
struct Token { id: Int }
struct Alpha { id: Int, tag: String }
struct Beta { id: Int, score: Int }
struct Gamma { id: String }

fn commonId(v: Alpha | Beta) -> Int { v.id }
fn mixedId(v: Alpha | Gamma) -> Int | String { v.id }
fn safeCommonId(v: (Alpha | Beta)?) -> Int? { v?.id }
fn setCommonId(v: Alpha | Beta, next: Int) { v.id = next }

fn narrowedRead(v: Token | String) -> Int {
    if v is Token {
        v.id
    } else {
        0
    }
}

fn narrowedWhen(v: Token | String) -> Int {
    when v {
        is Token -> v.id
        is String -> -1
    }
}

fn narrowedWrite(v: Token | String) -> Int {
    if v is Token {
        v.id = 99
        v.id
    } else {
        0
    }
}

let a = Alpha.{ id: 10, tag: "a" }
let b = Beta.{ id: 20, score: 5 }
let g = Gamma.{ id: "g-30" }
let t = Token.{ id: 7 }

observe(commonId(a))
observe(commonId(b))
setCommonId(a, 11)
observe(a.id)

let m1 = mixedId(a)
let m2 = mixedId(g)
observe(when m1 { is Int -> m1, is String -> -1 })
observe(when m2 { is Int -> "int", is String -> m2 })

let noneAB: (Alpha | Beta)? = null
let someAB: (Alpha | Beta)? = b
observe(safeCommonId(noneAB) == null)
observe(safeCommonId(someAB) ?: 0)

observe(narrowedRead(t))
observe(narrowedRead("text"))
observe(narrowedWhen(t))
observe(narrowedWhen("text"))
observe(narrowedWrite(t))
observe(t.id)
"#,
    );
    assert_eq!(
        out,
        vec![
            Value::Int(10),
            Value::Int(20),
            Value::Int(11),
            Value::Int(11),
            Value::String("g-30".into()),
            Value::Bool(true),
            Value::Int(20),
            Value::Int(7),
            Value::Int(0),
            Value::Int(7),
            Value::Int(-1),
            Value::Int(99),
            Value::Int(99),
        ]
    );
}

#[test]
fn eager_declaration_time_validation_of_recursive_structs_and_aliases() {
    // Unused illegal recursive structs and type aliases must fail immediately.
    for source in [
        "struct Bad { next: Bad }",
        "type Bad = Bad",
        "type BadOpt = BadOpt?",
        "struct MutualA { b: MutualB }\nstruct MutualB { a: MutualA }",
        "type AliasA = AliasB\ntype AliasB = AliasA",
        "struct BadGeneric<T> { next: BadGeneric<T> }",
        "type BadGenericAlias<T> = BadGenericAlias<T>",
    ] {
        let errs = errors(source);
        assert!(
            errs.iter().any(|e| e.contains("requires an indirection type")),
            "expected eager recursive type error for unused declaration `{source}`, got: {errs:?}"
        );
    }

    // Valid generic structs/aliases, indirect recursive structs, and mutually
    // recursive indirect structs (both unused and used) must remain valid.
    let out = run(
        r#"
struct UnusedBox<T> { v: T }
type UnusedPair<A, B> = (A, B)
struct UnusedNode { next: UnusedNode? }
struct UnusedTree { children: List<UnusedTree> }
struct UnusedEven { next: UnusedOdd? }
struct UnusedOdd { next: UnusedEven? }
struct UnusedGenericNode<T> { value: T, next: UnusedGenericNode<T>? }

struct Box<T> { v: T }
type Pair<A, B> = (A, B)
struct Node { value: Int, next: Node? }
struct Tree { value: Int, children: List<Tree> }
struct Even { value: Int, next: Odd? }
struct Odd { value: Int, next: Even? }

let b: Box<Int> = Box.{ v: 42 }
let p: Pair<Int, String> = (1, "ok")
let n = Node.{ value: 1, next: Node.{ value: 2, next: null } }
let t = Tree.{ value: 10, children: [Tree.{ value: 20, children: [] }] }
let e = Even.{ value: 2, next: Odd.{ value: 3, next: null } }

std.testing.assertEquals(t.children, [Tree.{ value: 20, children: [] }])

observe(b.v)
observe(p.0)
observe(n.next?.value ?: 0)
observe(t.value)
observe(e.next?.value ?: 0)
"#,
    );
    assert_eq!(
        out,
        vec![
            Value::Int(42),
            Value::Int(1),
            Value::Int(2),
            Value::Int(10),
            Value::Int(3),
        ]
    );
}
