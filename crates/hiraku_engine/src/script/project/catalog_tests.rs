use super::*;
use crate::vfs::HdpVfs;

#[test]
fn later_chapters_compile_from_the_session_snapshot_not_the_live_directory() {
    let root = std::env::temp_dir().join(format!("hiraku-index-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&root).unwrap();
    let entry = "startup.hks";
    let next = "chapter.hks";
    std::fs::write(root.join(entry), "log(\"startup\")").unwrap();
    std::fs::write(root.join(next), "log(\"original chapter\")").unwrap();
    std::fs::write(root.join("broken.hks"), "notARealNative()").unwrap();
    let vfs = HdpVfs::new(&root);
    let startup = compile_story_program(&vfs, entry).unwrap();
    let StoryProgram::Project { program, .. } = startup else { unreachable!() };
    assert!(!program.modules.iter().any(|m| m.bytecode.debug.source.as_ref().is_some_and(|s| s.path == next)));
    assert!(validate_full_story_project(&vfs, entry).unwrap_err().contains("notARealNative"));
    std::fs::remove_dir_all(&root).unwrap();
    let StoryProgram::Project { program, entry } = compile_story_program(&vfs, next).unwrap() else { unreachable!() };
    assert_eq!(program.modules[entry.0 as usize].bytecode.debug.source.as_ref().unwrap().text, "log(\"original chapter\")");
    assert!(compile_story_program(&vfs, "broken.hks").unwrap_err().contains("notARealNative"));
}

#[test]
fn story_goto_does_not_pull_downstream_story_graph() {
    let root = std::env::temp_dir().join(format!("hiraku-shallow-goto-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("startup.hks"), "story.goto(@ch01)\n").unwrap();
    std::fs::write(
        root.join("ch01.hks"),
        "notARealNative()\nstory.goto(@ch02)\n",
    )
    .unwrap();
    std::fs::write(root.join("ch02.hks"), "log(\"ch02\")\n").unwrap();
    let vfs = HdpVfs::new(&root);
    let startup = compile_story_program(&vfs, "startup.hks").unwrap();
    let StoryProgram::Project { program, .. } = startup else {
        unreachable!()
    };
    assert!(
        !program.modules.iter().any(|m| {
            m.bytecode
                .debug
                .source
                .as_ref()
                .is_some_and(|s| s.path == "ch02.hks")
        }),
        "startup.hks should not transitively pull ch02.hks through story.goto(@ch01)"
    );
    assert!(
        compile_story_program(&vfs, "ch01.hks")
            .unwrap_err()
            .contains("notARealNative")
    );
    std::fs::remove_dir_all(&root).unwrap();
}

