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
fn inferred() { answer() }
fn choose(flag: Bool) -> Int {
    if flag { return answer() }
    answer()
}
fn inferredBranch(flag: Bool) {
    if flag { answer() } else { answer() }
}
fn branch(flag: Bool) -> Int {
    if flag { answer() } else { answer() }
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
