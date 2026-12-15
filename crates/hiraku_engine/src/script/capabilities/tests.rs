use super::*;

#[test]
fn cinematic_input_and_printer_effects_are_typed_and_ordered() {
    let code = compile_story_bytecode("cinematic.hks",
            "story.input(.{ enabled: false })\nprinter.clear()\nprinter.hide().time(1.5s)\nprinter.show()\nstory.input(.{ enabled: true })")
            .expect("cinematic signatures");
    let mut runtime = ExecutionRuntime::new(code).expect("runtime");
    let mut host = StoryNativeHost::new();
    host.context.dialogue.speaker = Some("Alice".into());
    host.context.dialogue.buffer = Some("Previous line".into());
    let mut effects = Vec::new();
    while let Some(event) = runtime.step().expect("step") {
        match event {
            ExecutionEvent::Call { execution, call } => {
                let StoryCallOutcome::Return(value) = host.call(&call).expect("native call") else {
                    panic!("expected ordinary native return");
                };
                runtime.resume(execution, value).expect("resume");
                effects.extend(
                    host.drain_submissions()
                        .flat_map(NativeSubmission::into_effects),
                );
            }
            ExecutionEvent::Completed { .. } => break,
            _ => {}
        }
    }
    assert_eq!(
        effects,
        vec![
            StoryEffect::InputMode(crate::input::policy::InputMode {
                enabled: false,
                ..Default::default()
            }),
            StoryEffect::ClearDialogueText,
            StoryEffect::HidePrinter {
                duration: Some(Duration::from_millis(1500)),
                clear: true,
            },
            StoryEffect::ShowPrinter,
            StoryEffect::InputMode(crate::input::policy::InputMode::default()),
        ]
    );
    assert!(host.context.dialogue.speaker.is_none() && host.context.dialogue.buffer.is_none());
    assert!(compile_story_bytecode("invalid.hks", "story.input(.{ enabled: 1 })").is_err());
    assert!(compile_story_bytecode("invalid.hks", "printer.hide(1.5)").is_err());
    assert!(compile_story_bytecode("invalid.hks", "printer.hide().time(1.5)").is_err());
    assert!(duration(ScriptDuration::from_nanos(-1)).is_err());
}

#[test]
fn actor_hide_clears_discarded_animation_for_every_alias() {
    let mut host = StoryNativeHost::new();
    let alice = host.context.actors.char("alice".into()).expect("actor");
    let alias =
        native_api::native_alias(&mut host.context, alice, "alternate".into()).expect("alias");
    for actor in [alice, alias] {
        native_api::native_at(
            &mut host.context,
            actor,
            ActorPlacement::Slot(ActorSlot::Right),
        )
        .expect("position");
        native_api::actor_time(&mut host.context, actor, 0.4).expect("placement timing");
        native_api::native_actor_offset(&mut host.context, actor, Point::Absolute(5.0, 0.0))
            .expect("offset");
    }
    native_api::native_hide(&mut host.context, alice, Duration::from_secs(70), Easing::Linear)
        .expect("prevalidated duration");
    for actor in [alice, alias] {
        let state = &host.context.actors.presentations[&actor.0];
        assert!(state.pending_offset.is_none());
        assert!(state.placement_animation.is_none());
        assert!(!state.visible);
    }
    assert!(matches!(
        host.drain_submissions().flat_map(NativeSubmission::into_effects).collect::<Vec<_>>().as_slice(),
        [StoryEffect::HideCharacter { duration, .. }] if *duration == Duration::from_secs(70)
    ));
    native_api::native_show(&mut host.context, alias).expect("show alias");
    host.context.commit_actor(alias.0).expect("commit show");
    assert!(matches!(
        host.drain_submissions()
            .flat_map(NativeSubmission::into_effects)
            .collect::<Vec<_>>()
            .as_slice(),
        [StoryEffect::ShowCharacter {
            placement_animation: None,
            ..
        }]
    ));
}

#[test]
fn actor_identity_visibility_and_retained_state_survive_host_restore() {
    let mut host = StoryNativeHost::new();
    let alice = host
        .context
        .actors
        .char("alice".into())
        .expect("actor handle");
    native_api::native_actor_rotation(&mut host.context, alice, 40.0).expect("rotation");
    assert!(native_api::native_actor_rotation(&mut host.context, alice, f64::NAN).is_err());
    host.context.actors.scale(alice, 0.5).expect("scale");
    host.context
        .actors
        .emotion(alice, "happy".into())
        .expect("emotion");
    host.context
        .commit_actor(alice.0)
        .expect("commit hidden actor");
    assert!(host.drain_submissions().next().is_none());
    native_api::native_show(&mut host.context, alice).expect("show");
    host.context.commit_actor(alice.0).expect("commit show");
    host.drain_submissions();
    let mut host = StoryNativeHost::restore(host.snapshot());
    assert_eq!(
        host.context
            .actors
            .actor_mut(alice.0)
            .expect("restored actor")
            .rotation,
        40.0
    );
    assert_eq!(
        host.context
            .actors
            .char("alice".into())
            .expect("same actor")
            .0,
        alice.0
    );
    native_api::native_hide(&mut host.context, alice, Duration::ZERO, Easing::Linear).expect("hide");
    host.drain_submissions();
    host.context
        .actors
        .emotion(alice, "sad".into())
        .expect("edit hidden actor");
    host.context
        .commit_actor(alice.0)
        .expect("commit while hidden");
    assert!(host.drain_submissions().next().is_none());
    native_api::native_show(&mut host.context, alice).expect("show retained actor");
    host.context
        .commit_actor(alice.0)
        .expect("commit retained actor");
    assert!(
        matches!(host.drain_submissions().flat_map(NativeSubmission::into_effects).collect::<Vec<_>>().as_slice(),[StoryEffect::ShowCharacter {scale,expressions,..}] if *scale==0.5 && expressions==&["happy","sad"])
    );
}
use crate::script::execution_runtime::{ExecutionEvent, ExecutionRuntime};

#[test]
fn movie_submits_real_playback_completion() {
    let manifest = story_manifest();
    assert!(manifest.resolve("movie").is_some());
    let bytecode = compile_story_bytecode("entry.hks", "movie(\"movies/opening.webm\").await()")
        .expect("the movie story API must compile");
    let mut runtime =
        crate::script::story::StoryRuntime::new(bytecode).expect("the movie story must initialize");
    assert!(matches!(
        runtime.step().expect("movie must execute"),
        Some(crate::script::story::StoryRuntimeEvent::TaskEffect {
            effect: StoryEffect::MovieBackground { path, .. }, ..
        }) if path == "movies/opening.webm"
    ));
}

#[test]
fn printer_speed_is_a_validated_native_effect() {
    for (source, expected) in [
        ("printer.speed(0.05)", Some(0.05)),
        ("printer.speed(0)", None),
    ] {
        let bytecode = compile_story_bytecode("printer.hks", source).expect("speed signature");
        let mut runtime = ExecutionRuntime::new(bytecode).expect("runtime");
        let Some(ExecutionEvent::Call { call, .. }) = runtime.step().expect("call") else {
            panic!("expected native call");
        };
        let mut host = StoryNativeHost::new();
        let result = host.call(&call);
        if let Some(value) = expected {
            result.expect("valid speed");
            assert_eq!(
                host.drain_submissions()
                    .flat_map(NativeSubmission::into_effects)
                    .collect::<Vec<_>>(),
                vec![StoryEffect::DialogueSpeed(value)]
            );
        } else {
            assert!(result.is_err());
        }
    }
}
