use hiraku_script::{
    BuiltinId, BuiltinManifest, Bytecode, Instruction, LinkedProgram, LinkedVm, LinkedVmError,
    LinkedVmEvent, Register, ScriptSource, SerializedLinkedProgram, Vm, VmError, VmEvent, bhson,
    compile_project, compile_with_manifest, hson, parse_program,
};

fn empty_manifest() -> BuiltinManifest {
    BuiltinManifest::new(Vec::<(String, BuiltinId)>::new())
}

fn compile_single(source: &str) -> Bytecode {
    let program = parse_program(source).expect("test source parses");
    let manifest = empty_manifest();
    compile_with_manifest(&program, 1, &manifest).expect("test source compiles")
}

fn run_single(source: &str) -> Result<(), VmError> {
    let bytecode = compile_single(source);
    let mut vm = Vm::new(bytecode).expect("vm init");
    loop {
        match vm.step()? {
            Some(VmEvent::Completed(_)) | None => return Ok(()),
            Some(VmEvent::Statement(_)) | Some(VmEvent::BudgetExhausted) => {}
            Some(other) => panic!("unexpected vm event: {other:?}"),
        }
    }
}

fn run_linked_program(
    program: LinkedProgram,
    entry_id: hiraku_script::ModuleId,
) -> Result<(), LinkedVmError> {
    let mut vm = LinkedVm::new(program, entry_id).expect("linked vm init");
    loop {
        match vm.step()? {
            Some(LinkedVmEvent::Completed(_)) | None => return Ok(()),
            Some(LinkedVmEvent::Statement(_)) | Some(LinkedVmEvent::BudgetExhausted) => {}
            Some(other) => panic!("unexpected linked vm event: {other:?}"),
        }
    }
}

#[test]
fn string_contains_starts_with_ends_with_core_and_edge_cases() {
    let src = r#"
let .{ assertTrue, assertFalse, assertEquals } = std.testing

// Basic ASCII checks
assertTrue("hello world".contains("world"))
assertTrue("hello world".contains("hello"))
assertTrue("hello world".contains("lo wo"))
assertFalse("hello world".contains("World"))
assertFalse("hello world".contains("xyz"))

assertTrue("hello world".startsWith("hello"))
assertFalse("hello world".startsWith("world"))
assertFalse("hello world".startsWith("Hello"))

assertTrue("hello world".endsWith("world"))
assertFalse("hello world".endsWith("hello"))
assertFalse("hello world".endsWith("World"))

// Empty needle / prefix / suffix and empty haystack
assertTrue("abc".contains(""))
assertTrue("abc".startsWith(""))
assertTrue("abc".endsWith(""))
assertTrue("".contains(""))
assertTrue("".startsWith(""))
assertTrue("".endsWith(""))
assertFalse("".contains("a"))
assertFalse("".startsWith("a"))
assertFalse("".endsWith("a"))

// Exact match and longer needle than haystack
assertTrue("exact".contains("exact"))
assertTrue("exact".startsWith("exact"))
assertTrue("exact".endsWith("exact"))
assertFalse("hi".contains("hello"))
assertFalse("hi".startsWith("hello"))
assertFalse("hi".endsWith("hello"))

// Unicode / CJK / Japanese / Chinese / emoji UTF-8 boundaries
assertTrue("恋×シンアイ彼女".contains("シンアイ"))
assertTrue("恋×シンアイ彼女".startsWith("恋×"))
assertTrue("恋×シンアイ彼女".endsWith("彼女"))
assertFalse("恋×シンアイ彼女".contains("愛"))

assertTrue("你好世界".startsWith("你好"))
assertTrue("你好世界".endsWith("世界"))
assertTrue("你好世界".contains("好世"))
assertFalse("你好世界".startsWith("世界"))
assertFalse("你好世界".endsWith("你好"))

assertTrue("🌸🚀✨".contains("🚀"))
assertTrue("🌸🚀✨".startsWith("🌸"))
assertTrue("🌸🚀✨".endsWith("✨"))
assertFalse("🌸🚀✨".contains("🔥"))

// Dynamic strings, f-strings, self-aliasing, named args
let base = "alpha" + "-" + "beta"
let suffix = f"be{'ta'}"
assertTrue(base.contains(suffix))
assertTrue(base.endsWith(suffix))
assertTrue(base.startsWith("alpha-"))
assertTrue(base.contains(base))
assertTrue(base.startsWith(base))
assertTrue(base.endsWith(base))
assertTrue("hello".contains(needle: "ell"))
assertTrue("hello".startsWith(prefix: "he"))
assertTrue("hello".endsWith(suffix: "lo"))

// Closures capturing haystacks and patterns
fn makeMatcher(prefix: String, tag: String, suffix: String) -> (String) -> Bool {
    { input: String ->
        input.startsWith(prefix) && input.contains(tag) && input.endsWith(suffix)
    }
}
let matchRoute = makeMatcher("/story/", "chapter", ".hks")
assertTrue(matchRoute("/story/chapter_01.hks"))
assertFalse(matchRoute("/ui/chapter_01.hks"))
assertFalse(matchRoute("/story/prologue.hks"))
assertFalse(matchRoute("/story/chapter_01.txt"))

// Return type is Bool
let c: Bool = "abc".contains("b")
let s: Bool = "abc".startsWith("a")
let e: Bool = "abc".endsWith("c")
assertEquals((c, s, e), (true, true, true))
"#;
    run_single(src).expect("standalone VM execution succeeds");
}

#[test]
fn string_methods_are_inlined_into_direct_vm_instructions() {
    let code = compile_single(
        r#"
let a = "hello world".contains("world")
let b = "hello world".startsWith("hello")
let c = "hello world".endsWith("world")
"#,
    );
    assert!(
        code.instructions
            .iter()
            .any(|ins| matches!(ins, Instruction::StringContains { .. })),
        "expected @:inline String.contains to emit Instruction::StringContains"
    );
    assert!(
        code.instructions
            .iter()
            .any(|ins| matches!(ins, Instruction::StringStartsWith { .. })),
        "expected @:inline String.startsWith to emit Instruction::StringStartsWith"
    );
    assert!(
        code.instructions
            .iter()
            .any(|ins| matches!(ins, Instruction::StringEndsWith { .. })),
        "expected @:inline String.endsWith to emit Instruction::StringEndsWith"
    );
    assert!(
        !code
            .instructions
            .iter()
            .any(|ins| matches!(ins, Instruction::Call(_))),
        "expected @:inline String methods to avoid Call instructions in entry"
    );
}

#[test]
fn string_methods_bytecode_serde_and_linked_program_roundtrip() {
    let lib = ScriptSource {
        path: "filters.hks".into(),
        namespace: Some("filters".into()),
        source: r#"
global let hasCjk = "恋×シンアイ彼女".contains("シンアイ")
global let hasPrefix = "你好世界".startsWith("你好")
global let hasSuffix = "你好世界".endsWith("世界")

global fn classify(path: String) -> String {
    let check = { s: String -> s.contains("/ui/") }
    if path.startsWith("res://") && check(path) && path.endsWith(".hks") {
        return "ui-script"
    }
    if path.endsWith(".hks") {
        return "story-script"
    }
    return "other"
}
"#
        .into(),
    };
    let entry = ScriptSource {
        path: "main.hks".into(),
        namespace: None,
        source: r#"
let .{ assertTrue, assertEquals } = std.testing

assertTrue(@filters.hasCjk)
assertTrue(@filters.hasPrefix)
assertTrue(@filters.hasSuffix)
assertEquals(@filters.classify("res://assets/ui/title.hks"), "ui-script")
assertEquals(@filters.classify("story/ch01.hks"), "story-script")
assertEquals(@filters.classify("readme.md"), "other")
assertTrue("".startsWith(""))
assertTrue("abc".contains(""))
"#
        .into(),
    };

    let manifest = empty_manifest();
    let compiled = compile_project(vec![lib, entry], &manifest).expect("project compiles");
    let entry_id = compiled.paths["main.hks"];

    // 1. Direct linked execution
    run_linked_program(compiled.program.clone(), entry_id).expect("direct execution succeeds");

    let manifest_arc = std::sync::Arc::new(manifest);
    // 2. SerializedLinkedProgram BHSON round-trip + hydrate + execute
    let serialized = compiled.program.to_serializable(true);
    let bhson_bytes = bhson::to_vec(&serialized).expect("bhson encode SerializedLinkedProgram");
    let decoded_bhson: SerializedLinkedProgram =
        bhson::from_slice(&bhson_bytes).expect("bhson decode SerializedLinkedProgram");
    let hydrated_bhson = LinkedProgram::from_serializable(decoded_bhson, manifest_arc.clone())
        .expect("hydrate bhson");
    run_linked_program(hydrated_bhson, entry_id).expect("hydrated bhson execution succeeds");

    // 3. SerializedLinkedProgram HSON round-trip + hydrate + execute
    let hson_bytes = hson::to_vec(&serialized).expect("hson encode SerializedLinkedProgram");
    let decoded_hson: SerializedLinkedProgram =
        hson::from_slice(&hson_bytes).expect("hson decode SerializedLinkedProgram");
    let hydrated_hson =
        LinkedProgram::from_serializable(decoded_hson, manifest_arc).expect("hydrate hson");
    run_linked_program(hydrated_hson, entry_id).expect("hydrated hson execution succeeds");

    // 4. Standalone Bytecode round-trip with all three instructions + existing instructions
    let standalone = compile_single(
        r#"
let .{ assertTrue, assertFalse } = std.testing
assertTrue("你好世界".startsWith("你好"))
assertTrue("你好世界".endsWith("世界"))
assertTrue("恋×シンアイ彼女".contains("シンアイ"))
assertFalse("".contains("a"))
"#,
    );
    let code_bin = bhson::to_vec(&standalone).expect("bhson encode Bytecode");
    let code_decoded: Bytecode = bhson::from_slice(&code_bin).expect("bhson decode Bytecode");
    assert_eq!(standalone, code_decoded);
    let mut vm = Vm::new(code_decoded).expect("vm init after round-trip");
    loop {
        match vm.step().expect("vm step") {
            Some(VmEvent::Completed(_)) | None => break,
            Some(VmEvent::Statement(_)) | Some(VmEvent::BudgetExhausted) => {}
            Some(other) => panic!("unexpected vm event: {other:?}"),
        }
    }
}

#[test]
fn string_methods_fingerprints_distinguish_predicates() {
    let c = compile_single(r#"let x = "abc".contains("a")"#)
        .fingerprint()
        .expect("contains fingerprint");
    let s = compile_single(r#"let x = "abc".startsWith("a")"#)
        .fingerprint()
        .expect("startsWith fingerprint");
    let e = compile_single(r#"let x = "abc".endsWith("a")"#)
        .fingerprint()
        .expect("endsWith fingerprint");
    assert_ne!(c, s);
    assert_ne!(c, e);
    assert_ne!(s, e);
}

#[test]
fn string_methods_reject_invalid_types_arity_and_direct_intrinsics() {
    let manifest = empty_manifest();
    let bad_cases = [
        r#"let x = "abc".contains(123)"#,
        r#"let x = "abc".startsWith(true)"#,
        r#"let x = "abc".endsWith(null)"#,
        r#"let x = "abc".contains()"#,
        r#"let x = "abc".contains("a", "b")"#,
        r#"let x = "abc".startsWith()"#,
        r#"let x = "abc".endsWith()"#,
        r#"let x = intrinsics.string.contains("abc", "a")"#,
        r#"let x = intrinsics.string.startsWith("abc", "a")"#,
        r#"let x = intrinsics.string.endsWith("abc", "c")"#,
    ];
    for source in bad_cases {
        let program = parse_program(source).expect("syntax parses");
        let err = compile_with_manifest(&program, 1, &manifest)
            .expect_err(&format!("expected compile error for: {source}"));
        assert!(
            !err.is_empty(),
            "expected non-empty error list for: {source}"
        );
    }
}

#[test]
fn string_methods_vm_rejects_non_string_register_without_panicking() {
    for make_ins in [
        |dst, left, right| Instruction::StringContains { dst, left, right },
        |dst, left, right| Instruction::StringStartsWith { dst, left, right },
        |dst, left, right| Instruction::StringEndsWith { dst, left, right },
    ] {
        let mut code = compile_single("let a = 1\nlet b = 2");
        code.instructions = vec![
            Instruction::Constant {
                dst: Register(0),
                value: hiraku_script::Constant::Int(1),
            },
            Instruction::Constant {
                dst: Register(1),
                value: hiraku_script::Constant::Int(2),
            },
            make_ins(Register(2), Register(0), Register(1)),
            Instruction::Halt,
        ];
        code.register_count = 3;
        let mut vm = Vm::new(code).expect("vm init");
        let err = vm
            .step()
            .expect_err("non-String operand must return TypeMismatch");
        assert!(
            matches!(err, VmError::TypeMismatch(_)),
            "expected TypeMismatch, got {err:?}"
        );
    }
}
