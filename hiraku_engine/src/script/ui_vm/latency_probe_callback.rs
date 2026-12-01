// TEMPORARY latency diagnostic; remove this file and callback.rs latency_probe hooks.
use super::*;
use crate::script::ui_vm::evaluation::evaluate_ui_component_named;
use crate::state::StoredValue;
use crate::texture::TextureCatalog;
use crate::ui::{ScreenNode, ScreenSpec, UiModels};
use std::cell::Cell;
use std::time::Instant;

const PHASES: [&str; 7] = [
    "captured_globals_merge", "context_models_clone", "linked_vm_construct",
    "globals_import", "initialized_and_readonly", "run_including_export", "final_export",
];
thread_local! {
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
    static TIMES: Cell<[u64; 7]> = const { Cell::new([0; 7]) };
}
fn record(index: usize, started: Instant) {
    TIMES.with(|times| {
        let mut values = times.get();
        values[index] += started.elapsed().as_nanos() as u64;
        times.set(values);
    });
}
pub(super) struct Tick(Option<Instant>);
impl Tick {
    pub(super) fn new() -> Self {
        Self(ACTIVE.with(|active| active.get()).then(Instant::now))
    }
    pub(super) fn mark(&mut self, index: usize) {
        if let Some(started) = self.0 {
            record(index, started);
            self.0 = Some(Instant::now());
        }
    }
}
pub(super) struct Span(usize, Option<Instant>);
impl Span {
    pub(super) fn new(index: usize) -> Self {
        Self(index, ACTIVE.with(|active| active.get()).then(Instant::now))
    }
}
impl Drop for Span {
    fn drop(&mut self) {
        if let Some(started) = self.1 { record(self.0, started); }
    }
}

struct Sample {
    total_ns: u64,
    main_ns: u64,
    finish_ns: u64,
    io: bool,
    phases: [u64; 7],
    effects: usize,
    output_globals: usize,
}
fn invoke(
    callback: &UiCallback,
    globals: &BTreeMap<String, Value>,
    models: &UiModels,
    arguments: &[Value],
) -> (Sample, Output) {
    TIMES.with(|times| times.set([0; 7]));
    ACTIVE.with(|active| active.set(true));
    // Argument cloning is host dispatch overhead and intentionally included.
    let started = Instant::now();
    let progress = start_ui_callback_with_args(callback, globals, models, arguments.to_vec())
        .expect("real callback starts");
    let main_ns = started.elapsed().as_nanos() as u64;
    let mut finish_ns = 0;
    let (io, output) = match progress {
        UiCallbackProgress::Ready(output) => (false, output),
        UiCallbackProgress::Io(continuation) => {
            let finish_started = Instant::now();
            let output = futures_lite::future::block_on(continuation.finish())
                .expect("real IO continuation finishes");
            finish_ns = finish_started.elapsed().as_nanos() as u64;
            (true, output)
        }
    };
    let total_ns = started.elapsed().as_nanos() as u64;
    ACTIVE.with(|active| active.set(false));
    let phases = TIMES.with(Cell::get);
    (Sample {
        total_ns, main_ns, finish_ns, io, phases,
        effects: output.0.len(), output_globals: output.1.len(),
    }, output)
}
fn print_sample(label: &str, temperature: &str, sample: &Sample) {
    print!("LATENCY_CALLBACK label={label} temperature={temperature} total_us={:.3} main_us={:.3} finish_us={:.3} io={} effects={} exported_globals={}",
        sample.total_ns as f64 / 1000.0, sample.main_ns as f64 / 1000.0,
        sample.finish_ns as f64 / 1000.0, sample.io, sample.effects, sample.output_globals);
    for (index, phase) in PHASES.iter().enumerate() {
        print!(" {phase}_us={:.3}", sample.phases[index] as f64 / 1000.0);
    }
    println!(" run_excluding_export_us={:.3} lifecycle_residual_us={:.3}",
        sample.phases[5].saturating_sub(sample.phases[6]) as f64 / 1000.0,
        sample.total_ns.saturating_sub(sample.phases[..6].iter().sum()) as f64 / 1000.0);
}
fn measure(
    label: &str, callback: &UiCallback, models: &UiModels, arguments: &[Value],
    initial_globals: BTreeMap<String, Value>, repetitions: usize,
) -> Output {
    let code_instructions: usize = callback.program.modules.iter().map(|module| {
        let code = module.execution_bytecode();
        code.instructions.len() + code.regions.iter().map(|region| region.instructions.len()).sum::<usize>()
            + code.functions().iter().map(|function| function.instructions.len()).sum::<usize>()
    }).sum();
    let symbols: usize = callback.program.modules.iter()
        .map(|module| module.execution_bytecode().symbols.symbols().len()).sum();
    let captures = match callback.callable.as_ref() {
        Value::Closure { captures, .. } => captures.len(), _ => 0,
    };
    println!("LATENCY_CALLBACK_META label={label} modules={} instructions={code_instructions} symbols={symbols} callable_capture_slots={captures} captured_global_count={} required_globals={:?} model_roots={}",
        callback.program.modules.len(), callback.globals.len(), callback.required_globals,
        models.roots().count());
    let (first, mut output) = invoke(callback, &initial_globals, models, arguments);
    print_sample(label, "first_invocation_after_materialization", &first);
    let mut samples = Vec::with_capacity(repetitions);
    for _ in 0..repetitions {
        let (sample, next) = invoke(callback, &output.1, models, arguments);
        std::hint::black_box(&next);
        samples.push(sample);
        output = next;
    }
    let mut latencies: Vec<_> = samples.iter().map(|sample| sample.total_ns).collect();
    latencies.sort_unstable();
    let average = |f: fn(&Sample) -> u64| samples.iter().map(f).sum::<u64>() as f64 / repetitions as f64 / 1000.0;
    print!("LATENCY_CALLBACK_WARM label={label} repetitions={repetitions} mean_us={:.3} p50_us={:.3} p95_us={:.3} max_us={:.3} main_mean_us={:.3} finish_mean_us={:.3} io_count={} effects_total={}",
        average(|sample| sample.total_ns), latencies[repetitions / 2] as f64 / 1000.0,
        latencies[(repetitions - 1) * 95 / 100] as f64 / 1000.0,
        latencies[repetitions - 1] as f64 / 1000.0,
        average(|sample| sample.main_ns), average(|sample| sample.finish_ns),
        samples.iter().filter(|sample| sample.io).count(), samples.iter().map(|sample| sample.effects).sum::<usize>());
    for (index, phase) in PHASES.iter().enumerate() {
        print!(" {phase}_mean_us={:.3}", samples.iter().map(|sample| sample.phases[index]).sum::<u64>() as f64 / repetitions as f64 / 1000.0);
    }
    println!(" run_excluding_export_mean_us={:.3} lifecycle_residual_mean_us={:.3}",
        average(|sample| sample.phases[5].saturating_sub(sample.phases[6])),
        average(|sample| sample.total_ns.saturating_sub(sample.phases[..6].iter().sum())));
    output
}
fn materialize(label: &str, path: &str, source: &str, textures: &TextureCatalog) -> ScreenSpec {
    let evaluate = || evaluate_ui_component_named(path, source, UiContext::default(), textures, &TermCatalog::default())
        .unwrap_or_else(|error| panic!("{label}: {error}"));
    let started = Instant::now();
    let screen = evaluate();
    println!("LATENCY_CALLBACK_MATERIALIZE label={label} source_bytes={} first_ms={:.3}", source.len(), started.elapsed().as_secs_f64() * 1000.0);
    let started = Instant::now();
    let cached = evaluate();
    println!("LATENCY_CALLBACK_MATERIALIZE label={label} cached_ms={:.3}", started.elapsed().as_secs_f64() * 1000.0);
    std::hint::black_box(cached);
    screen
}
fn callbacks(nodes: &[ScreenNode], clicks: &mut Vec<UiCallback>, changes: &mut Vec<UiCallback>, presses: &mut Vec<UiCallback>) {
    for node in nodes {
        match node {
            ScreenNode::Button(button) => {
                if let Some(callback) = &button.on_click { clicks.push(callback.clone()); }
                if let Some(callback) = &button.layout.on_pressed_change { presses.push(callback.as_ref().clone()); }
                callbacks(&button.children, clicks, changes, presses);
            }
            ScreenNode::ImageButton(button) => {
                if let Some(callback) = &button.on_click { clicks.push(callback.clone()); }
            }
            ScreenNode::Input(input) => {
                if let Some(callback) = &input.on_change { changes.push(callback.clone()); }
            }
            ScreenNode::Toggle(toggle) => {
                if let Some(callback) = &toggle.on_change { changes.push(callback.clone()); }
            }
            ScreenNode::Row(container) | ScreenNode::Column(container) => callbacks(&container.children, clicks, changes, presses),
            ScreenNode::Scrollable(scroll) => callbacks(&scroll.children, clicks, changes, presses),
            _ => {}
        }
    }
}
fn history_models(lines: usize) -> UiModels {
    // Actual trial07 dialogue excerpt, represented with production history fields.
    let lines_text = ["我们睡前的时候", "经过了诺亚的房门口啦。", "如果那里有一具尸体，", "不可能会没发现吧？"];
    let entries: Vec<_> = (0..lines).map(|index| StoredValue::Map(BTreeMap::from([
        ("id".into(), StoredValue::Int(index as i64)),
        ("canRollback".into(), StoredValue::Bool(true)),
        ("speaker".into(), StoredValue::String("coco".into())),
        ("text".into(), StoredValue::String(lines_text[index % lines_text.len()].into())),
        ("secondaryText".into(), StoredValue::String(String::new())),
        ("voice".into(), StoredValue::String(String::new())),
        ("summary".into(), StoredValue::String(String::new())),
    ]))).collect();
    let text = (0..lines).map(|index| lines_text[index % lines_text.len()]).collect::<Vec<_>>().join("\n");
    println!("LATENCY_CALLBACK_HISTORY lines={lines} aggregate_text_bytes={} above_default_128_entry_limit={}", text.len(), lines > 128);
    let mut models = UiModels::default();
    if lines != 0 {
        models.set("history", StoredValue::Map(BTreeMap::from([
            ("entries".into(), StoredValue::Array(entries)),
            ("text".into(), StoredValue::String(text)),
        ])));
    }
    models
}

#[test]
#[ignore = "temporary latency probe"]
fn latency_probe_callback_real_paths() {
    assert!(!cfg!(debug_assertions), "run optimized --release probe");
    const ROOT: &str = "/Users/laolittle/ProjectHiraku/manosabars/assets/main_hdp_contents";
    println!("LATENCY_CALLBACK_NOTES units=us unless explicitly ms; phases nest final_export inside run; lifecycle_residual includes destruction plus uninstrumented setup; first invocation is not process-cold VM/string pool because evaluator already ran; first callback may initialize callback REGISTRY; no effects are applied to engine or OS");
    let textures = crate::texture::load_texture_catalog(&crate::vfs::HdpVfs::new(ROOT))
        .expect("read actual texture descriptors without GPU or archive packing");
    let counter = materialize("counter", "memory://latency-counter.ui.hks",
        "import ui.widgets.*\nglobal var count: Int = 0\ncanvas { button { text(\"Count\") }.onClick { count += 1 } }", &textures);
    let ScreenNode::Button(button) = &counter.children[0] else { panic!("counter button") };
    let counter_callback = button.on_click.as_ref().expect("materialized callback");
    let empty_models = UiModels::default();
    let counter_output = measure("counter", counter_callback, &empty_models, &[], BTreeMap::new(), 64);
    assert_eq!(counter_output.1["count"], Value::Int(65));
    assert!(counter_output.0.is_empty());

    let settings_path = format!("{ROOT}/ui/settings.ui.hks");
    let settings_source = std::fs::read_to_string(&settings_path).expect("actual settings source");
    let settings = materialize("actual_settings", &settings_path, &settings_source, &textures);
    let (mut clicks, mut changes, mut presses) = (Vec::new(), Vec::new(), Vec::new());
    callbacks(&settings.children, &mut clicks, &mut changes, &mut presses);
    let speed = changes.first().expect("actual text speed slider");
    // Source traversal: close, three page tabs, two fullscreen buttons, reset.
    assert_eq!(clicks.len(), 7, "actual settings callback order");
    let page = &clicks[1];
    let preference = measure("actual_settings_textspeed", speed, &empty_models, &[Value::Number(1.25)], BTreeMap::new(), 64);
    assert_eq!(preference.1["speed"], Value::Number(1.25));
    assert!(matches!(preference.0.as_slice(), [UiEffect::SetPreference(_)]));
    let reset = clicks.last().expect("actual reset preferences button");
    let preference_reset = measure("actual_settings_reset", reset, &empty_models, &[], BTreeMap::new(), 64);
    assert_eq!(preference_reset.0.len(), 2);
    for lines in [0, 128, 1000, 5000] {
        let models = history_models(lines);
        measure(&format!("settings_page_history_{lines}"), page, &models, &[], BTreeMap::new(), 64);
        measure(&format!("counter_history_{lines}"), counter_callback, &models, &[], BTreeMap::new(), 64);
    }

    let execution_path = format!("{ROOT}/ui/execution.ui.hks");
    let execution_source = std::fs::read_to_string(&execution_path).expect("actual hold screen source");
    let execution = materialize("actual_execution", &execution_path, &execution_source, &textures);
    let (mut clicks, mut changes, mut presses) = (Vec::new(), Vec::new(), Vec::new());
    callbacks(&execution.children, &mut clicks, &mut changes, &mut presses);
    let held = measure("actual_execution_press", presses.first().expect("hold button"), &empty_models,
        &[Value::Bool(true)], BTreeMap::new(), 64);
    assert_eq!(held.1["held"], Value::Bool(true));
    assert!(!held.0.is_empty());
    let frame = execution.on_update.as_ref().expect("execution frame callback");
    let delta = [Value::Duration(hiraku_script::ScriptDuration::from_nanos(16_666_667))];
    let frame_output = measure("actual_execution_held_frame", frame, &empty_models, &delta, held.1, 64);
    assert!(matches!(frame_output.1["amount"], Value::Number(amount) if amount > 0.0));
    measure("actual_execution_idle_frame", frame, &empty_models, &delta, BTreeMap::new(), 64);
    let large_history = history_models(5000);
    measure("actual_execution_frame_history_5000", frame, &large_history, &delta, BTreeMap::new(), 64);

    // Every generated button is rendered/materialized, and its callback is real.
    // The selected callback stays a single increment as the useful UI program grows.
    for buttons in [1, 32, 128, 512] {
        let mut source = "import ui.widgets.*\nglobal var count: Int = 0\ncanvas {\n".to_owned();
        for index in 0..buttons {
            source.push_str(&format!("button {{ text(\"Item {index}\") }}.onClick {{ count += 1 }}\n"));
        }
        source.push_str("}\n");
        let label = format!("program_buttons_{buttons}");
        let screen = materialize(&label, &format!("memory://{label}.ui.hks"), &source, &textures);
        assert_eq!(screen.children.len(), buttons);
        let ScreenNode::Button(button) = &screen.children[0] else { panic!("generated real button") };
        let output = measure(&label, button.on_click.as_ref().unwrap(), &empty_models, &[], BTreeMap::new(), 64);
        assert_eq!(output.1["count"], Value::Int(65));
    }
    // Long labels are actual displayed/captured data, read by the real handler.
    for bytes in [16, 4096, 65_536, 262_144] {
        let label = format!("capture_label_bytes_{bytes}");
        let source = format!("import ui.widgets.*\nglobal var count: Int = 0\nfn item(label: String) -> UiNode {{ button {{ text(label) }}.onClick {{ if label != \"\" {{ count += 1 }} }} }}\ncanvas {{ item(\"{}\") }}", "x".repeat(bytes));
        let screen = materialize(&label, &format!("memory://{label}.ui.hks"), &source, &textures);
        let ScreenNode::Button(button) = &screen.children[0] else { panic!("captured label button") };
        let output = measure(&label, button.on_click.as_ref().unwrap(), &empty_models, &[], BTreeMap::new(), 64);
        assert_eq!(output.1["count"], Value::Int(65));
    }
}
