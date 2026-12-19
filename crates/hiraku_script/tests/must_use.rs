use hiraku_script::{
    BuiltinId, BuiltinManifest, CompileWarningCollector, HirArena, ScriptSource,
    compile_with_manifest, lower_to_hir, parse_program, project::compile_project_with_hir_pass,
};

fn manifest() -> BuiltinManifest {
    BuiltinManifest::new(Vec::<(String, BuiltinId)>::new())
}

fn warnings(source: &str) -> Vec<&str> {
    let program = parse_program(source).unwrap();
    compile_with_manifest(&program, 0, &manifest()).unwrap();
    let arena = HirArena::new();
    let hir = lower_to_hir(&arena, &program, None).unwrap();
    hir.warnings
        .iter()
        .map(|warning| {
            assert!(warning.message.contains("@:mustUse"));
            let diagnostic = warning.diagnostic(hiraku_script::SourceId::new("test.hks"));
            assert_eq!(diagnostic.severity, hiraku_script::Severity::Warning);
            assert_eq!(diagnostic.labels.len(), 1);
            &source[warning.span.unwrap().range()]
        })
        .collect()
}

#[test]
fn discarded_values() {
    let source = r#"
@:mustUse
global fn answer() -> Int { 42 }
@:mustUse
struct Ticket { id: Int }
extend Ticket {
    @:mustUse
    fn number(self) -> Int { self.id }
}
fn make() -> Ticket { Ticket.{ id: 1 } }
@:mustUse
fn both() -> Ticket { make() }
@:mustUse
struct Parcel<T> { item: T }
fn parcel() -> Parcel<Int> { .{ item: 1 } }
fn unannotatedProcedure() { answer() }
answer()
Ticket.{ id: 2 }
make()
make().number()
both()
parcel()
"#;
    assert_eq!(
        warnings(source),
        [
            "answer()",
            "answer()",
            "Ticket.{ id: 2 }",
            "make()",
            "make().number()",
            "both()",
            "parcel()"
        ]
    );
}

#[test]
fn consumed_values() {
    let source = r#"
@:mustUse
fn answer() -> Int { 42 }
fn take(n: Int) {}
let x = answer()
let _ = answer()
var y: Int = 0
y = answer()
take(answer())
fn explicit() -> Int { return answer() }
fn implicit() -> Int { answer() }
fn choose(flag: Bool) -> Int {
    if flag { return answer() }
    answer()
}
fn returnBranch(flag: Bool) -> Int {
    if flag { return answer() } else { return answer() }
}
fn branch(flag: Bool) -> Int {
    if flag { answer() } else { answer() }
}
fn elseIfBranch(a: Bool, b: Bool) -> Int {
    if a { answer() } else if b { answer() } else { answer() }
}
enum Choice { first, second }
fn select(choice: Choice) -> Int {
    when choice {
        .first -> answer()
        .second -> { answer() }
    }
}
let callback: () -> Int = { answer() }
fn run(callback: Function) {}
run { answer() }
@:mustUse
fn noop() -> Unit {}
noop()
"#;
    assert!(warnings(source).is_empty());
}

#[test]
fn invalid_targets() {
    for attr in ["inline", "trackCaller", "statementCommit"] {
        let program = parse_program(&format!("@:{attr}\nstruct Ticket {{ id: Int }}")).unwrap();
        let errors = compile_with_manifest(&program, 0, &manifest()).unwrap_err();
        assert!(
            errors
                .iter()
                .any(|error| error.message.contains(attr) && error.message.contains("struct"))
        );
    }
}

#[test]
fn imported_values() {
    let mut collector = CompileWarningCollector::default();
    let sources = [
        (
            "lib.hks",
            r#"
@:mustUse
global fn answer() -> Int { 42 }
@:mustUse
global struct Ticket { id: Int }
global fn make() -> Ticket { .{ id: 1 } }
"#,
        ),
        (
            "main.hks",
            "@lib.answer()\n@lib.make()\nlet _ = @lib.make()",
        ),
    ];
    compile_project_with_hir_pass(
        sources
            .into_iter()
            .map(|(path, source)| ScriptSource {
                path: path.into(),
                source: source.into(),
                namespace: None,
            })
            .collect(),
        &manifest(),
        &mut collector,
    )
    .unwrap();
    assert_eq!(collector.modules["main.hks"].len(), 2, "{collector:?}");
}

#[test]
fn only_the_committed_result_is_discarded() {
    let source = r#"
@:mustUse
struct Builder { value: Int }
struct Operation { value: Int }
@:statementCommit
fn commit(builder: Builder) -> Operation { .{ value: builder.value } }
@:mustUse
fn make() -> Builder { .{ value: 1 } }
make()
"#;
    assert!(warnings(source).is_empty());
    assert_eq!(
        warnings(&source.replace("struct Operation", "@:mustUse\nstruct Operation")),
        ["make()"]
    );
}

#[test]
fn never_and_unit_calls_are_exempt_but_unit_bodies_discard_values() {
    let source = r#"
@:mustUse
fn stop() -> Never { unreachable() }
@:mustUse
fn value() -> Int { 1 }
fn discard() -> Unit { value() }
stop()
"#;
    assert_eq!(warnings(source), ["value()"]);
}

#[test]
fn unannotated_tail_if_remains_a_statement_and_commits_builders() {
    let source = r#"
struct Receipt { id: Int }
struct Builder { value: Int }
global var committed: Int = 0
@:statementCommit
fn commit(builder: Builder) {
    committed = committed + builder.value
}
fn writeUnit() {}
fn deleteReceipt() -> Receipt { .{ id: 1 } }
fn makeBuilder(v: Int) -> Builder { .{ value: v } }
fn removeSlot(flag: Bool) {
    if flag { writeUnit() }
    else { deleteReceipt() }
}
fn applyTint(mode: Int) {
    if mode == 1 {
        makeBuilder(2)
    } else if mode == 2 {
        makeBuilder(3)
    }
}
fn applyEither(flag: Bool) {
    if flag { makeBuilder(5) } else { makeBuilder(7) }
}
removeSlot(true)
removeSlot(false)
applyTint(1)
applyTint(2)
applyEither(true)
applyEither(false)
"#;
    assert!(warnings(source).is_empty());

    let program = parse_program(source).unwrap();
    let bytecode = compile_with_manifest(&program, 0, &manifest()).unwrap();
    let mut vm = hiraku_script::Vm::new(bytecode).unwrap();
    while !matches!(
        vm.step().unwrap(),
        Some(hiraku_script::VmEvent::Completed(_))
    ) {}
    assert_eq!(
        vm.global("committed"),
        Some(hiraku_script::Value::Int(2 + 3 + 5 + 7))
    );
}

#[test]
fn if_values_consume_only_the_selected_tail_and_commit_the_binding_once() {
    let source = r#"
struct Builder { id: Int }
global var commits = 0
@:statementCommit
fn commit(value: Builder) { commits += value.id }
@:mustUse
fn make(id: Int) -> Builder { .{ id: id } }
@:mustUse
fn answer() -> Int { 42 }
let selected = if true { make(1); make(2) } else { make(4) }
let n = if false { answer() } else if true { answer(); answer() } else { answer() }
if true { answer() } else { make(8) }
"#;
    assert_eq!(warnings(source), ["answer()", "answer()"]);
    let code = compile_with_manifest(&parse_program(source).unwrap(), 0, &manifest()).unwrap();
    let mut vm = hiraku_script::Vm::new(code).unwrap();
    while !matches!(vm.step().unwrap(), Some(hiraku_script::VmEvent::Completed(_))) {}
    assert_eq!(vm.global("commits"), Some(hiraku_script::Value::Int(3)));
}

#[test]
fn unannotated_tail_if_warns_on_discarded_must_use_values() {
    let source = r#"
@:mustUse
fn answer() -> Int { 42 }
fn inferredBranch(flag: Bool) {
    if flag { answer() } else { answer() }
}
"#;
    assert_eq!(warnings(source), ["answer()", "answer()"]);
}

#[test]
fn conditional_arms_follow_the_enclosing_when_position() {
    let source = r#"
enum Mode { voice, text }
@:mustUse
fn answer() -> Int { 42 }
let mode: Mode = .voice
when mode {
    .voice -> { if true { answer() } }
    .text -> { if false { 1 } else { "done" } }
}
let selected = when mode {
    .voice -> if true { answer() } else { answer() }
    .text -> 0
}
"#;
    assert_eq!(warnings(source), ["answer()"]);
}
