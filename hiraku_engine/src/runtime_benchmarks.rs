//! Opt-in headless baselines; run with `cargo test -p hiraku-engine --lib
//! runtime_benchmarks -- --ignored --nocapture --test-threads=1`.
//! Prefer `--release` for comparisons; never compare different build profiles.
//! Timing includes allocation-counter overhead. Counts cover this thread only;
//! reallocations count as allocations and bytes are requested, not peak/live bytes.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    collections::BTreeMap,
    hint::black_box,
    time::{Duration, Instant},
};

use hiraku_script::Value;

use crate::{
    glossary::TermCatalog,
    script::{story::{StoryRuntime, StoryRuntimeEvent, compile_story_bytecode}, ui::{UiContext, evaluate_ui_component_named_with_args}, capabilities::{StoryEffect, StoryWait}},
    state::{SaveGameData, StoredValue},
    texture::TextureCatalog,
};

thread_local! {
    static ALLOCATIONS: Cell<Option<(u64, u64)>> = const { Cell::new(None) };
}

/// Process-wide live and peak heap bytes of the test binary. Cheap relaxed
/// counters: approximate under races, exact for single-threaded phases.
static LIVE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static PEAK: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Live heap bytes now and the peak since the last call; resets the peak.
pub(crate) fn take_heap() -> (usize, usize) {
    use std::sync::atomic::Ordering::Relaxed;
    let live = LIVE.load(Relaxed);
    (live, PEAK.swap(live, Relaxed).max(live))
}

fn grow(size: usize) {
    use std::sync::atomic::Ordering::Relaxed;
    let live = LIVE.fetch_add(size, Relaxed) + size;
    PEAK.fetch_max(live, Relaxed);
}

struct CountingAllocator;

fn record_allocation(size: usize) {
    let _ = ALLOCATIONS.try_with(|counter| {
        if let Some((calls, bytes)) = counter.get() {
            counter.set(Some((calls + 1, bytes + size as u64)));
        }
    });
}

// SAFETY: every allocation/deallocation is delegated unchanged to System.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc(layout) };
        if !pointer.is_null() {
            record_allocation(layout.size());
            grow(layout.size());
        }
        pointer
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc_zeroed(layout) };
        if !pointer.is_null() {
            record_allocation(layout.size());
            grow(layout.size());
        }
        pointer
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let pointer = unsafe { System.realloc(pointer, layout, new_size) };
        if !pointer.is_null() {
            record_allocation(new_size);
            LIVE.fetch_sub(layout.size(), std::sync::atomic::Ordering::Relaxed);
            grow(new_size);
        }
        pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) };
        LIVE.fetch_sub(layout.size(), std::sync::atomic::Ordering::Relaxed);
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

struct AllocationScope;

impl Drop for AllocationScope {
    fn drop(&mut self) {
        ALLOCATIONS.with(|counter| counter.set(None));
    }
}

fn measure<T>(run: impl FnOnce() -> T) -> (T, Duration, u64, u64) {
    ALLOCATIONS.with(|counter| {
        assert!(counter.get().is_none(), "measurements cannot nest");
        counter.set(Some((0, 0)));
    });
    let scope = AllocationScope;
    let started = Instant::now();
    let value = run();
    let elapsed = started.elapsed();
    let (calls, bytes) = ALLOCATIONS.with(|counter| counter.get().unwrap());
    drop(scope);
    (value, elapsed, calls, bytes)
}

fn report(name: &str, sample: usize, elapsed: Duration, calls: u64, bytes: u64) {
    println!(
        "{name} sample={sample} profile={} elapsed_ms={:.3} allocations={calls} requested_bytes={bytes}",
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "optimized"
        },
        elapsed.as_secs_f64() * 1000.0,
    );
}

#[test]
#[ignore = "headless 100-global / 1000-dialogue performance baseline"]
fn story_global_records() {
    use std::fmt::Write;
    let mut source = String::new();
    for index in 0..100 {
        writeln!(
            source,
            "global let actor{index}: Actor = char(\"actor{index}\")"
        )
        .unwrap();
    }
    source.push_str("delay().time(0s).await()\n");
    for index in 0..1000 {
        writeln!(source, "actor0: \"Dialogue {index}\"").unwrap();
    }
    // Compilation, linking and global initialization are outside the measured region.
    let code = compile_story_bytecode("benchmark.hks", &source).expect("benchmark compiles");
    let expected: Vec<String> = (0..1000).map(|index| format!("Dialogue {index}")).collect();
    for sample in 0..=5 {
        let mut runtime = StoryRuntime::new(code.clone()).expect("benchmark runtime");
        let mut initialized = None;
        for _ in 0..1000 {
            match runtime.step().expect("initialize actors") {
                Some(StoryRuntimeEvent::TaskEffect { instance, effect: StoryEffect::Delay { .. }, .. }) => {
                    initialized = Some(instance);
                    break;
                }
                None => {} // A large initializer can exhaust a step's instruction budget.
                event => panic!("unexpected initialization event: {event:?}"),
            }
        }
        let initialized = initialized.expect("initializer exceeded its event budget");
        assert_eq!(
            runtime
                .export_globals()
                .expect("export initialized actors")
                .keys()
                .filter(|key| key.starts_with("actor"))
                .count(),
            100
        );
        runtime.complete_task_effect(initialized).expect("start dialogue workload");
        let ((said, waited), elapsed, calls, bytes) = measure(|| {
            let mut said = 0;
            let mut waited = 0;
            for _ in 0..20_000 {
                match black_box(&mut runtime).step().expect("step dialogue") {
                    Some(StoryRuntimeEvent::Effect(StoryEffect::Say { text, .. })) => {
                        assert_eq!(text, expected[said]);
                        said += 1;
                    }
                    Some(StoryRuntimeEvent::Wait(StoryWait::DialogueAdvance)) => {
                        waited += 1;
                        runtime.resume(Value::Unit).expect("advance dialogue");
                        black_box(runtime.take_text_records());
                    }
                    Some(StoryRuntimeEvent::Completed(_)) => return (said, waited),
                    None => {} // Cooperative VM budget yield, not completion.
                    event => panic!("unexpected benchmark event: {event:?}"),
                }
            }
            panic!("dialogue benchmark exceeded its event budget");
        });
        assert_eq!((said, waited), (1000, 1000));
        if sample != 0 {
            report(
                "story_100_globals_1000_dialogues",
                sample,
                elapsed,
                calls,
                bytes,
            );
        }
    }
}

const SAVE_PAGE: &str = r#"import ui.widgets.*
fn slot(key: String) -> UiNode {
    let occupied = storage.exists(key)
    let preview = storage.thumbnail(key)
    let problem = storage.problem(key)
    column {
        text(key).visible(occupied)
        if preview != null { text(preview!) }
        if problem != null { text(problem!) }
        button { text("Save") }.onClick { storage.save(key) }
    }
}
@ui
global fn main(args: .{}) -> UiNode {
    canvas {
        var index = 0
        while index < 12 {
            slot("benchmark-${index}")
            index += 1
        }
    }
}
"#;

#[test]
#[ignore = "headless 12-occupied-slot composition performance baseline"]
fn save_page_composition() {
    const CHILD: &str = "HIRAKU_SAVE_PAGE_BENCHMARK_CHILD";
    if std::env::var_os(CHILD).is_none() {
        // Storage uses cwd. Isolate the entire process rather than changing cwd
        // underneath parallel tests or touching any real project save slots.
        struct Scratch(std::path::PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "hiraku-save-page-benchmark-{}",
            uuid::Uuid::new_v4()
        )));
        std::fs::create_dir(&scratch.0).expect("isolated benchmark directory");
        let status = std::process::Command::new(std::env::current_exe().expect("test executable"))
            .args([
                "--exact",
                "runtime_benchmarks::save_page_composition",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD, "1")
            .current_dir(&scratch.0)
            .status()
            .expect("spawn isolated benchmark");
        assert!(status.success(), "save page benchmark child failed");
        return;
    }

    // Real generation publishing and decoding, not mocked storage; no game assets.
    use std::fmt::Write;
    let mut source = String::new();
    for index in 0..100 {
        write!(source, "global let record{index} = .{{").unwrap();
        for field in 0..24 {
            write!(source, "field{field}: \"benchmark record\",").unwrap();
        }
        source.push_str("}\n");
    }
    let program = compile_story_bytecode("benchmark.hks", &source).expect("compile saved globals");
    let mut story = StoryRuntime::new(program).expect("initialize saved globals");
    loop {
        match story.step().expect("initialize globals") {
            Some(StoryRuntimeEvent::Completed(_)) => break,
            None => {}
            event => panic!("unexpected initializer event: {event:?}"),
        }
    }
    let data = SaveGameData {
        resume_script: "benchmark.hks".into(),
        // The authoritative VM owns the same 100×24 logical records. The removed
        // flattened globals field must not be substituted with unrelated input data.
        vm_snapshot: Some(story.snapshot().expect("snapshot saved globals")),
        // Valid 1x1 PNG. This benchmark reads metadata, not thumbnail pixels.
        thumbnail_png: {
            let mut bytes = std::io::Cursor::new(Vec::new());
            image::DynamicImage::new_rgba8(1, 1)
                .write_to(&mut bytes, image::ImageFormat::Png)
                .expect("encode synthetic preview");
            bytes.into_inner()
        },
        ..Default::default()
    };
    for index in 0..12 {
        let publication = crate::storage::write_save_data_to_root(
            &crate::storage::save_root_path(),
            &format!("benchmark-{index}"),
            &data,
        )
        .expect("accept synthetic occupied slot");
        bevy::tasks::block_on(publication.wait()).expect("publish synthetic occupied slot");
    }
    let textures = TextureCatalog::default();
    let terms = TermCatalog::default();
    let (screen, elapsed, calls, bytes) = measure(|| {
        evaluate_ui_component_named_with_args(
            "save-page.ui.hks",
            SAVE_PAGE,
            UiContext::default(),
            &textures,
            &terms,
            &[StoredValue::Map(BTreeMap::new())],
        )
        .expect("compile and open save page")
    });
    report(
        "save_page_first_open_including_compile",
        1,
        elapsed,
        calls,
        bytes,
    );
    let composition = screen.composition.as_ref().expect("compiled composition");
    let globals = BTreeMap::new();
    for sample in 0..=5 {
        let (screen, elapsed, calls, bytes) = measure(|| {
            black_box(composition)
                .render(&globals, &textures, &terms)
                .expect("compose save page")
        });
        assert_eq!(screen.children.len(), 12);
        for (index, node) in screen.children.iter().enumerate() {
            let crate::ui::ScreenNode::Column(column) = node else {
                panic!("slot container")
            };
            assert_eq!(
                column.children.len(),
                3,
                "occupied slot has preview and no decoding problem"
            );
            let crate::ui::ScreenNode::Text(label) = &column.children[0] else {
                panic!("slot label")
            };
            assert_eq!(label.text, format!("benchmark-{index}"));
            let crate::ui::ScreenNode::Text(preview) = &column.children[1] else {
                panic!("preview metadata")
            };
            assert_eq!(preview.text, format!("save-thumbnail://benchmark-{index}"));
        }
        if sample != 0 {
            report(
                "save_page_12_occupied_slots_warm",
                sample,
                elapsed,
                calls,
                bytes,
            );
        }
    }
}
