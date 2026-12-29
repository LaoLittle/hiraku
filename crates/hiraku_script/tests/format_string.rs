use hiraku_script::{
    FunctionSignature, LinkedVm, LinkedVmEvent, NativeEffect, ScriptSource, ScriptType, Value,
    compile_project, format::format_source, native::NativeRegistry, parse_program,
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
    let take_text = registry
        .register_raw_fn("takeText", NativeEffect::Effect, |out: &mut Vec<Value>, call| {
            out.push(call.arguments[0].value.clone());
            Ok(Value::Unit)
        })
        .unwrap();
    registry
        .set_signature(
            take_text,
            FunctionSignature {
                receiver: None,
                parameters: vec![ScriptType::TextTemplate],
                variadic: None,
                result: ScriptType::Unit,
                auto_bounds: Vec::new(),
            },
        )
        .unwrap();
    registry
}

fn source(text: &str) -> Vec<ScriptSource> {
    vec![ScriptSource {
        path: "main.hks".into(),
        source: text.into(),
        namespace: None,
    }]
}

fn run(text: &str) -> Vec<Value> {
    let registry = base_registry();
    let project = compile_project(source(text), &registry.manifest())
        .unwrap_or_else(|errors| panic!("expected compile success, got: {errors:?}"));
    let mut vm = LinkedVm::new(project.program, project.paths["main.hks"]).expect("vm");
    let mut out = Vec::new();
    for _ in 0..10_000 {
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

fn strings(values: Vec<Value>) -> Vec<String> {
    values
        .into_iter()
        .map(|value| match value {
            Value::String(text) => text,
            other => panic!("expected String, got {other:?}"),
        })
        .collect()
}

fn errors(text: &str) -> Vec<String> {
    compile_project(source(text), &base_registry().manifest())
        .expect_err("expected compile error")
        .into_iter()
        .map(|error| error.error.message)
        .collect()
}

#[test]
fn format_strings_interpolate_escape_and_nest() {
    let out = strings(run(r#"
let name = "Alice"
let count = 5
let maybe: Int? = null
fn twice(n: Int) -> Int { n * 2 }
observe(f"Hello {name}!")
observe(f'Count: {count + 1}')
observe(f"{{literal}} {count} }}")
observe(f"outer {f"inner {name}"} done")
observe(f"elvis {maybe ?: 0}")
observe(f"map {.{ a: 1 }.a}")
observe(f"call {twice(count)} and {if count > 3 { "big" } else { "small" }}")
observe(f"plain")
observe(f"dollar ${count} and ${{count}}")
observe(f"literal ${"${name}"}")
observe(f"literal {"${name}"}")
observe(f"escaped \$100")
observe("${name} and $name stay literal")
observe("""raw ${name} stays literal""")
observe('${name} stays literal')
observe(f"quote \"{name}\"\ttab")
let raw_prefix = "${"
observe(raw_prefix)
observe(f"unclosed-like {raw_prefix}")
"#));
    assert_eq!(
        out,
        [
            "Hello Alice!",
            "Count: 6",
            "{literal} 5 }",
            "outer inner Alice done",
            "elvis 0",
            "map 1",
            "call 10 and big",
            "plain",
            "dollar $5 and ${count}",
            "literal $${name}",
            "literal ${name}",
            "escaped $100",
            "${name} and $name stay literal",
            "raw ${name} stays literal",
            "${name} stays literal",
            "quote \"Alice\"\ttab",
            "${",
            "unclosed-like ${",
        ]
    );
}

#[test]
fn raw_multiline_format_strings_dedent_and_keep_backslashes() {
    let out = strings(run(r#"
let who = "world"
let items = 3
observe(f"""
    Hello {who},
      you have {items:02} items \n {{ok}}
    """)
"#));
    assert_eq!(out, ["Hello world,\n  you have 03 items \\n {ok}"]);
}

#[test]
fn format_specifiers_render_numbers_and_text() {
    let out = strings(run(r#"
let slot = 7
let ratio = 0.256
let val = 5
let code = 255
let s = "hi"
let big: UInt = 48879
let neg = -3
observe(f"{slot:02}|{ratio:.1}|{val:+}|{code:04x}|{s:>8}|")
observe(f"{big:X}|{ratio:.1%}|{3.14159:.2f}|{s:*^6}|{neg:03}|{s:<4}|")
observe(f"{(slot ?: 0):>4}|{slot as Float:.3f}")
"#));
    assert_eq!(
        out,
        [
            "07|0.3|+5|00ff|      hi|",
            "BEEF|25.6%|3.14|**hi**|-03|hi  |",
            "   7|7.000",
        ]
    );
}

#[test]
fn format_strings_are_never_translatable_text() {
    let out = run(r#"
let n = 2
takeText(f"plain")
takeText(f"n = {n}")
"#);
    assert_eq!(
        out,
        [Value::String("plain".into()), Value::String("n = 2".into())],
        "format strings stay dynamic Strings even where TextTemplate is expected"
    );
}

#[test]
fn identifier_f_is_unaffected() {
    let out = run(r#"
fn f(text: String) -> String { text + "!" }
let rec = .{ f: 1 }
observe(f("call"))
observe(f ("spaced"))
observe(rec.f)
"#);
    assert_eq!(
        out,
        [
            Value::String("call!".into()),
            Value::String("spaced!".into()),
            Value::Int(1),
        ]
    );
}

#[test]
fn format_string_errors_are_reported() {
    let errs = errors("let x = 1\nlet s = f\"bad } brace\"");
    assert!(errs.iter().any(|e| e.contains('}')), "unmatched brace: {errs:?}");

    let errs = errors("let s = f\"empty {}\"");
    assert!(!errs.is_empty(), "empty interpolation must fail");

    let errs = errors("let x = 1\nlet s = f\"{x:q}\"");
    assert!(
        errs.iter().any(|e| e.contains("invalid format specifier")),
        "invalid spec: {errs:?}"
    );

    let errs = errors("let x = 1.5\nlet s = f\"{x:04x}\"");
    assert!(
        errs.iter().any(|e| e.contains("format specifier `04x` expects Int or UInt")),
        "float with hex spec: {errs:?}"
    );

    let errs = errors("let s = \"a\"\nlet t = f\"{s:02}\"");
    assert!(
        errs.iter().any(|e| e.contains("expects Int, UInt or Float")),
        "string with zero padding: {errs:?}"
    );

    let errs = errors("let b = true\nlet t = f\"{b:>4}\"");
    assert!(
        errs.iter().any(|e| e.contains("format specifier `>4`")),
        "bool with alignment: {errs:?}"
    );

    let errs = errors("let t = f\"unterminated {1 + 2\"");
    assert!(!errs.is_empty(), "unterminated interpolation must fail");
}

#[test]
fn format_strings_have_static_string_type() {
    let errs = errors("let n = 1\nlet x: Int = f\"{n}\"");
    assert!(
        errs.iter().any(|e| e.contains("expected Int, got String")),
        "f-string is String: {errs:?}"
    );
}

#[test]
fn formatter_preserves_format_strings() {
    let text = "let name = \"A\"\nlet s = f\"hi {name:>4} {{x}}\"\nlet t = f\"\"\"\n    multi {name}\n    \"\"\"\n";
    let formatted = format_source(text, hiraku_script::format::FormatOptions::default())
        .expect("formats");
    assert_eq!(formatted, text);
    assert_eq!(parse_program(text).unwrap(), parse_program(&formatted).unwrap());
}
