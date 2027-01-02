use crate::{
    BuiltinId, LinkedVm, LinkedVmEvent, NativeEffect, ScriptDuration, ScriptSource,
    compile_project, native::NativeRegistry,
};

#[derive(Clone, Copy, crate::HksHandle)]
#[hks(handle_type = 1101)]
struct NamespaceBuilder(u64);

#[derive(Clone, Copy, crate::HksHandle)]
#[hks(handle_type = 1102)]
struct NamespaceOperation(u64);

type Events = Vec<(&'static str, u64)>;

fn receiver(registry: &mut NativeRegistry<Events>, builtin: BuiltinId) {
    let mut signature = registry.signature(builtin).unwrap().clone();
    signature.receiver = Some(signature.parameters.remove(0));
    registry.set_signature(builtin, signature).unwrap();
}

fn registry() -> NativeRegistry<Events> {
    let mut registry = NativeRegistry::new();
    registry.register_fn("factory", NativeEffect::Effect,
        |events: &mut Events, id: u64| {
            events.push(("make", id));
            Ok(NamespaceBuilder(id))
        }).unwrap();
    registry.register_selector_fn("factory", "stop", NativeEffect::Effect,
        |events: &mut Events, target: Option<NamespaceOperation>| {
            let id = target.map_or(0, |operation| operation.0);
            events.push(("stop", id));
            Ok(NamespaceBuilder(id))
        }).unwrap();
    let time = registry.register_selector_fn("NamespaceBuilder", "time", NativeEffect::Effect,
        |events: &mut Events, builder: NamespaceBuilder, duration: ScriptDuration| {
            assert_eq!(duration.as_nanos(), 1_000_000);
            events.push(("time", builder.0));
            Ok(builder)
        }).unwrap();
    receiver(&mut registry, time);
    let commit = registry.register_selector_fn("NamespaceBuilder", "commit", NativeEffect::Effect,
        |events: &mut Events, builder: NamespaceBuilder| {
            events.push(("commit", builder.0));
            Ok(NamespaceOperation(builder.0))
        }).unwrap();
    receiver(&mut registry, commit);
    registry.set_statement_commit(commit).unwrap();
    let builder_await = registry.register_selector_fn("NamespaceBuilder", "await", NativeEffect::Effect,
        |events: &mut Events, builder: NamespaceBuilder| {
            events.push(("await builder", builder.0));
            Ok(())
        }).unwrap();
    receiver(&mut registry, builder_await);
    let operation_await = registry.register_selector_fn("NamespaceOperation", "await", NativeEffect::Effect,
        |events: &mut Events, operation: NamespaceOperation| {
            events.push(("await operation", operation.0));
            Ok(())
        }).unwrap();
    receiver(&mut registry, operation_await);
    registry
}

fn source(text: &str) -> ScriptSource {
    ScriptSource { path: "main.hks".into(), source: text.into(), namespace: None }
}

#[test]
fn native_factory_and_receiverless_namespace_preserve_commit_and_await_boundaries() {
    let registry = registry();
    let project = compile_project(vec![source(r#"
        let playback = factory(11)
        playback.await()
        factory.stop().time(1ms).await()
        factory.stop(playback).time(1ms).await()
        let stopped = factory.stop(playback).time(1ms)
        stopped.await()
    "#)], &registry.manifest()).expect("factory and static namespace coexist");
    let mut vm = LinkedVm::new(project.program, project.paths["main.hks"]).unwrap();
    let mut events = Events::new();
    loop {
        match vm.step().unwrap() {
            Some(LinkedVmEvent::Call(call)) => {
                let result = registry.call(&mut events, &call).unwrap();
                vm.resume(result).unwrap();
            }
            Some(LinkedVmEvent::Completed(_)) => break,
            _ => {}
        }
    }
    assert_eq!(events, vec![
        ("make", 11), ("commit", 11), ("await operation", 11),
        ("stop", 0), ("time", 0), ("await builder", 0),
        ("stop", 11), ("time", 11), ("await builder", 11),
        ("stop", 11), ("time", 11), ("commit", 11), ("await operation", 11),
    ]);
}

#[test]
fn namespace_dispatch_does_not_allow_builder_or_callable_escape() {
    let manifest = registry().manifest();
    for text in [
        "let reference = factory",
        "let reference = factory.stop",
        "fn misuse(factory: NamespaceBuilder) { factory.stop() }",
        "fn misuse(builder: NamespaceBuilder) { builder.time(1ms).await(); builder.time(1ms).await() }",
    ] {
        let errors = compile_project(vec![source(text)], &manifest)
            .expect_err("only an actual native namespace avoids the receiver boundary");
        assert!(errors.iter().any(|error| error.error.message.contains("ephemeral builder")), "{text}: {errors:?}");
    }
    let method_ref_errors = compile_project(
        vec![source("fn misuse(builder: NamespaceBuilder) { let reference = builder.time }")],
        &manifest,
    )
    .expect_err("taking an instance method without calling it must fail");
    assert!(
        method_ref_errors
            .iter()
            .any(|error| error.error.message.contains("is a method of `NamespaceBuilder`")),
        "{method_ref_errors:?}"
    );
}
