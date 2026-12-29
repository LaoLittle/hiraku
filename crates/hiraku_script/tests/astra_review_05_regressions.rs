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
    assert_eq!(BYTECODE_VERSION, 32);
    let manifest = BuiltinManifest::new(Vec::<(String, BuiltinId)>::new());
    let mut code = compile_with_manifest(&parse_program("let s = \"hello\"").unwrap(), 1, &manifest)
        .expect("compile");
    assert_eq!(code.version, 32);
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
fn p1_05_imported_and_static_context_functions_cannot_escape_as_values() {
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

    // Imported bare identifier.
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
let p = current
"#
                .into(),
                namespace: None,
            },
        ],
        &manifest,
    );
    assert!(
        errs1
            .iter()
            .any(|e| e.contains("a `@:context` function must be called directly")),
        "expected direct-call error for imported @:context fn, got: {errs1:?}"
    );

    // Local static @:context method.
    let errs2 = errors(
        r#"
struct S {}
extend S {
    @:context(n: Int)
    fn stat() -> Int { n }
}
let p = S.stat
"#,
    );
    assert!(
        errs2
            .iter()
            .any(|e| e.contains("a `@:context` function must be called directly")),
        "expected direct-call error for static @:context method, got: {errs2:?}"
    );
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
    // Valid shapes succeed.
    let out = run(
        r#"
fn ok(a: Any, b: Any, c: Any) -> Any {
    let (_, _) = a
    let (x, ()) = b
    let () = c
    x
}
observe(ok((1, 2), (7, ()), ()))
"#,
    );
    assert_eq!(out, vec![Value::Int(7)]);

    // Non-tuple with wildcards fails at runtime.
    let _ = run_expect_vm_err(
        r#"
fn unpack(value: Any) {
    let (_, _) = value
}
unpack(42)
"#,
    );

    // Wrong arity with wildcard fails at runtime.
    let _ = run_expect_vm_err(
        r#"
fn first(value: Any) -> Any {
    let (x, _) = value
    x
}
let _ = first((1,))
"#,
    );

    // Non-unit element in Unit subpattern fails at runtime.
    let _ = run_expect_vm_err(
        r#"
fn checkUnit(value: Any) {
    let (_, ()) = value
}
checkUnit((1, 2))
"#,
    );

    // Non-unit value in top-level Unit pattern fails at runtime.
    let _ = run_expect_vm_err(
        r#"
fn checkTopUnit(value: Any) {
    let () = value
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
