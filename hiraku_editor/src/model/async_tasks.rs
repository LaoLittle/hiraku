//! Async Task Producer <-> Consumer pairing (`par`, `seq`, `let h = ...`, `h.await()`),
//! deferred-await splitting/folding helpers, and project-wide function signature indexing.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use bevy::prelude::Color;
use hiraku_script::ast::{Stmt, TypeExpr, TypeExprKind};

use super::command_list::{AsyncExecMode, CommandFields, CommandItem};
use super::project::EditorProject;

/// Palette for distinguishing concurrent task handle badges & Command List lifecycle lanes.
pub const TASK_BADGE_COLORS: [Color; 6] = [
    Color::srgb(0.28, 0.80, 0.88), // cyan
    Color::srgb(0.95, 0.66, 0.30), // amber
    Color::srgb(0.68, 0.52, 0.96), // violet
    Color::srgb(0.42, 0.86, 0.56), // emerald
    Color::srgb(0.94, 0.48, 0.66), // rose
    Color::srgb(0.56, 0.74, 0.98), // sky
];

pub fn task_color(index: usize) -> Color {
    TASK_BADGE_COLORS[index % TASK_BADGE_COLORS.len()]
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskHandleInfo {
    pub handle: String,
    pub tag: String, // e.g. "#1"
    pub color_index: usize,
    pub producer_cmd_idx: usize,
    pub producer_line: usize,
    pub producer_summary: String,
    pub consumer_cmd_indices: Vec<usize>,
    pub consumer_lines: Vec<usize>,
    /// True when `producer` is immediately followed by a single `handle.await()` at the same
    /// scope and `handle` is not referenced anywhere else.
    pub is_adjacent_single_use: bool,
}

#[derive(Clone, Debug, Default)]
pub struct TaskBindingAnalysis {
    pub tasks: Vec<TaskHandleInfo>,
    /// Map from command index -> index into `tasks` (for both Producer and Consumer commands).
    pub cmd_to_task: BTreeMap<usize, usize>,
    /// Consumer command indices that can be folded into their immediately preceding Producer row.
    pub folded_consumer_cmds: BTreeMap<usize, usize>, // consumer_cmd_idx -> producer_cmd_idx
    /// Producer command indices whose immediately following `await` was folded into them.
    pub folded_producer_cmds: BTreeMap<usize, usize>, // producer_cmd_idx -> consumer_cmd_idx
    /// Consumer `AwaitTask` indices whose handle is undefined or appears *before* its Producer.
    pub invalid_order_awaits: BTreeSet<usize>,
    pub unresolved_awaits: BTreeSet<usize>,
    /// Pre-filtered non-adjacent tasks with at least one consumer after their producer:
    /// `(task_index, producer_cmd_idx, last_consumer_cmd_idx)`.
    pub deferred_spans: Vec<(usize, usize, usize)>,
}

impl TaskBindingAnalysis {
    pub fn info_for_cmd(&self, cmd_idx: usize) -> Option<&TaskHandleInfo> {
        self.cmd_to_task.get(&cmd_idx).and_then(|&i| self.tasks.get(i))
    }

    /// Returns all active task handles spanning across `cmd_idx` (for Command List gutter lanes):
    /// `(task_index, is_start, is_end)`.
    pub fn gutter_spans_at(&self, cmd_idx: usize) -> Vec<(usize, bool, bool)> {
        let mut out = Vec::new();
        for &(ti, producer_idx, last_consumer) in &self.deferred_spans {
            if cmd_idx >= producer_idx && cmd_idx <= last_consumer {
                let t = &self.tasks[ti];
                out.push((
                    ti,
                    cmd_idx == producer_idx,
                    t.consumer_cmd_indices.contains(&cmd_idx),
                ));
            }
        }
        out
    }
}

/// Returns the handle name if `item` produces a bound task/value handle.
pub fn producer_handle_name(item: &CommandItem) -> Option<&str> {
    match &item.fields {
        CommandFields::AsyncBlock {
            exec_mode: AsyncExecMode::Handle,
            handle_name,
            ..
        } if !handle_name.trim().is_empty() => Some(handle_name.trim()),
        CommandFields::FluentCall { handle_name, .. } if !handle_name.trim().is_empty() => {
            Some(handle_name.trim())
        }
        CommandFields::ActionCall { handle_name, .. } if !handle_name.trim().is_empty() => {
            Some(handle_name.trim())
        }
        CommandFields::Variable { name, .. } if !name.trim().is_empty() => Some(name.trim()),
        _ => None,
    }
}

/// Computes the index immediately after `producer_idx` and its nested indented block children.
fn next_sibling_after_subtree(commands: &[CommandItem], producer_idx: usize) -> usize {
    let base_indent = commands[producer_idx].indent;
    let mut i = producer_idx + 1;
    while i < commands.len() && commands[i].indent > base_indent {
        i += 1;
    }
    i
}

/// Analyzes Producer <-> Consumer (`AwaitTask`) bindings across a script's parsed Command List.
pub fn analyze_task_bindings(commands: &[CommandItem]) -> TaskBindingAnalysis {
    let mut analysis = TaskBindingAnalysis::default();

    // 1. Collect all consumer handles first so we only promote `Variable` producers that are
    // actually awaited/cancelled (while always promoting explicit AsyncBlock / FluentCall handles).
    let mut awaited_handles: BTreeSet<String> = BTreeSet::new();
    for item in commands {
        if let CommandFields::AwaitTask { handle, .. } = &item.fields
            && !handle.trim().is_empty()
        {
            awaited_handles.insert(handle.trim().to_string());
        }
    }

    // 2. Register producers in appearance order.
    let mut handle_to_task: BTreeMap<String, usize> = BTreeMap::new();
    for (idx, item) in commands.iter().enumerate() {
        let is_explicit_task_producer = matches!(
            &item.fields,
            CommandFields::AsyncBlock {
                exec_mode: AsyncExecMode::Handle,
                ..
            } | CommandFields::FluentCall { .. }
                | CommandFields::ActionCall { .. }
        );
        let Some(handle) = producer_handle_name(item) else {
            continue;
        };
        if !is_explicit_task_producer && !awaited_handles.contains(handle) {
            continue;
        }
        if !awaited_handles.contains(handle)
            && !matches!(
                &item.fields,
                CommandFields::AsyncBlock {
                    exec_mode: AsyncExecMode::Handle,
                    ..
                }
            )
        {
            // Regular `let x = call()` that is never awaited — do not badge as a pending task
            // unless it is an explicit `let x = par/seq { ... }`.
            continue;
        }
        let task_idx = analysis.tasks.len();
        analysis.tasks.push(TaskHandleInfo {
            handle: handle.to_string(),
            tag: format!("#{}", task_idx + 1),
            color_index: task_idx,
            producer_cmd_idx: idx,
            producer_line: item.line,
            producer_summary: item.summary.clone(),
            consumer_cmd_indices: Vec::new(),
            consumer_lines: Vec::new(),
            is_adjacent_single_use: false,
        });
        handle_to_task.insert(handle.to_string(), task_idx);
        analysis.cmd_to_task.insert(idx, task_idx);
    }

    // 3. Pair every `AwaitTask` with its Producer and check ordering.
    for (idx, item) in commands.iter().enumerate() {
        let CommandFields::AwaitTask { handle, .. } = &item.fields else {
            continue;
        };
        let key = handle.trim();
        let Some(&task_idx) = handle_to_task.get(key) else {
            analysis.unresolved_awaits.insert(idx);
            continue;
        };
        let info = &mut analysis.tasks[task_idx];
        info.consumer_cmd_indices.push(idx);
        info.consumer_lines.push(item.line);
        analysis.cmd_to_task.insert(idx, task_idx);
        if idx < info.producer_cmd_idx {
            analysis.invalid_order_awaits.insert(idx);
        }
    }

    // 4. Mark adjacent single-use pairs (`let t = ...` immediately followed by `t.await()`).
    // Collect all structural candidates first, then verify non-reuse in a single linear O(bytes)
    // identifier scan over `commands` instead of an O(T * C * L) substring search per task.
    let mut adjacent_candidates: Vec<(usize, usize, usize)> = Vec::new(); // (task_idx, prod_idx, cons_idx)
    for (task_idx, task) in analysis.tasks.iter().enumerate() {
        if task.consumer_cmd_indices.len() == 1 {
            let consumer_idx = task.consumer_cmd_indices[0];
            let next_after = next_sibling_after_subtree(commands, task.producer_cmd_idx);
            if consumer_idx == next_after
                && commands[consumer_idx].indent == commands[task.producer_cmd_idx].indent
                && matches!(
                    commands[consumer_idx].fields,
                    CommandFields::AwaitTask {
                        is_cancel: false,
                        ..
                    }
                )
            {
                adjacent_candidates.push((task_idx, task.producer_cmd_idx, consumer_idx));
            }
        }
    }

    if !adjacent_candidates.is_empty() {
        let mut used_elsewhere = vec![false; adjacent_candidates.len()];
        let mut handle_buckets: HashMap<&str, Vec<usize>> =
            HashMap::with_capacity(adjacent_candidates.len());
        for (cand_pos, &(task_idx, _, _)) in adjacent_candidates.iter().enumerate() {
            handle_buckets
                .entry(analysis.tasks[task_idx].handle.as_str())
                .or_default()
                .push(cand_pos);
        }

        for (cmd_idx, cmd) in commands.iter().enumerate() {
            let bytes = cmd.raw_source.as_bytes();
            let mut i = 0;
            while i < bytes.len() {
                if is_ident_char(bytes[i]) {
                    let start = i;
                    i += 1;
                    while i < bytes.len() && is_ident_char(bytes[i]) {
                        i += 1;
                    }
                    // Safe because all bytes in [start..i] are ASCII (`is_ident_char`).
                    let token = &cmd.raw_source[start..i];
                    if let Some(bucket) = handle_buckets.get(token) {
                        for &cand_pos in bucket {
                            if !used_elsewhere[cand_pos] {
                                let (_, prod_idx, cons_idx) = adjacent_candidates[cand_pos];
                                if cmd_idx != prod_idx && cmd_idx != cons_idx {
                                    used_elsewhere[cand_pos] = true;
                                }
                            }
                        }
                    }
                } else {
                    i += 1;
                }
            }
        }

        for (cand_pos, &(task_idx, prod_idx, cons_idx)) in adjacent_candidates.iter().enumerate() {
            if !used_elsewhere[cand_pos] {
                analysis.tasks[task_idx].is_adjacent_single_use = true;
                analysis.folded_consumer_cmds.insert(cons_idx, prod_idx);
                analysis.folded_producer_cmds.insert(prod_idx, cons_idx);
            }
        }
    }

    // 5. Pre-index non-adjacent deferred spans for fast Command List gutter rendering.
    for (ti, t) in analysis.tasks.iter().enumerate() {
        if t.is_adjacent_single_use || t.consumer_cmd_indices.is_empty() {
            continue;
        }
        if let Some(&last_consumer) = t.consumer_cmd_indices.iter().max()
            && last_consumer > t.producer_cmd_idx
        {
            analysis
                .deferred_spans
                .push((ti, t.producer_cmd_idx, last_consumer));
        }
    }

    analysis
}

fn contains_ident(haystack: &str, ident: &str) -> bool {
    if ident.is_empty() {
        return false;
    }
    let bytes = haystack.as_bytes();
    let needle = ident.as_bytes();
    let mut pos = 0;
    while let Some(rel) = haystack[pos..].find(ident) {
        let start = pos + rel;
        let end = start + needle.len();
        let before_ok = start == 0 || !is_ident_char(bytes[start - 1]);
        let after_ok = end == bytes.len() || !is_ident_char(bytes[end]);
        if before_ok && after_ok {
            return true;
        }
        pos = start + 1;
    }
    false
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Candidate producer shown in the `AwaitTask` Inspector Target dropdown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveTaskCandidate {
    pub handle: String,
    pub line: usize,
    pub label: String,
}

/// Lists all task producers defined *before* `before_cmd_idx` in the active script.
pub fn active_task_candidates_before(
    commands: &[CommandItem],
    before_cmd_idx: usize,
) -> Vec<ActiveTaskCandidate> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for item in commands.iter().take(before_cmd_idx) {
        let Some(handle) = producer_handle_name(item) else {
            continue;
        };
        if seen.insert(handle.to_string()) {
            out.push(ActiveTaskCandidate {
                handle: handle.to_string(),
                line: item.line,
                label: format!("L{} · {} ({})", item.line, handle, item.summary),
            });
        }
    }
    out
}

/// Picks a unique safe handle identifier (`task_1`, `task_2`, ...) not used in `source`.
pub fn next_unique_task_handle(source: &str, prefix: &str) -> String {
    for n in 1..10_000 {
        let candidate = format!("{prefix}_{n}");
        if !contains_ident(source, &candidate) {
            return candidate;
        }
    }
    format!("{prefix}_handle")
}

/// Splits an immediately-awaited or background command into `let <handle> = <expr>` plus a
/// bound `<handle>.await()` line immediately below it so the user can drag the `await` anywhere.
pub fn split_command_to_deferred_await(
    source: &str,
    item: &CommandItem,
    handle: &str,
) -> Option<String> {
    if item.span.start > item.span.end || item.span.end > source.len() {
        return None;
    }
    let raw = source[item.span.clone()].trim();
    let stripped = raw
        .strip_suffix(".await()")
        .map(str::trim)
        .unwrap_or(raw);
    let indent_str = "    ".repeat(item.indent);
    let replacement = format!("let {handle} = {stripped}\n{indent_str}{handle}.await()");
    let mut out = String::with_capacity(source.len() + replacement.len());
    out.push_str(&source[..item.span.start]);
    out.push_str(&replacement);
    out.push_str(&source[item.span.end..]);
    Some(out)
}

// ---------------------------------------------------------------------------
// Project-Wide Function Signature Index (Builtin + User-Defined `fn`)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectParamSig {
    pub name: String,
    pub type_name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectFunctionSig {
    /// Callable spelling from the active script (e.g. `beginAdvUi`, `@common.fadeOut`, `ui.set`).
    pub call_name: String,
    pub source_path: Option<String>,
    pub line: Option<usize>,
    pub params: Vec<ProjectParamSig>,
    pub return_type: String,
    pub is_builtin: bool,
}

fn format_type_expr(ty: &TypeExpr) -> String {
    match &ty.kind {
        TypeExprKind::Unit => "Unit".into(),
        TypeExprKind::Named(n) => n.clone(),
        TypeExprKind::Member { object, name } => format!("{}.{}", format_type_expr(object), name),
        TypeExprKind::Nullable(inner) => format!("{}?", format_type_expr(inner)),
        TypeExprKind::List(inner) => format!("List<{}>", format_type_expr(inner)),
        TypeExprKind::Applied { name, .. } => name.clone(),
        TypeExprKind::Function { .. } => "Fn".into(),
        TypeExprKind::Tuple(_) => "Tuple".into(),
        TypeExprKind::Union(_) => "Union".into(),
        TypeExprKind::Record(_) => "Record".into(),
        TypeExprKind::Qualified { protocol, .. } => format_type_expr(protocol),
    }
}

/// Collects engine builtin actions + user-defined `fn` / `global fn` signatures from the project.
pub fn collect_project_functions(
    project: &EditorProject,
    active_script: Option<&str>,
) -> Vec<ProjectFunctionSig> {
    let mut out = builtin_action_signatures();
    let mut seen: BTreeSet<String> = out.iter().map(|f| f.call_name.clone()).collect();

    // 1. Local functions in active script first.
    if let Some(active) = active_script
        && let Some(doc) = project.documents.get(active)
        && doc.source.contains("fn ")
    {
        collect_fn_sigs_from_source(&doc.source, active, None, &mut out, &mut seen);
    }

    // 2. Exported `global fn` from non-UI project modules.
    let active_ref = active_script.unwrap_or("startup.hks");
    for (path, doc) in &project.documents {
        if !path.ends_with(".hks") || doc.is_ui_script || Some(path.as_str()) == active_script {
            continue;
        }
        if !doc.source.contains("global fn ") {
            continue;
        }
        let mod_ref = EditorProject::format_relative_script_target(active_ref, path);
        collect_fn_sigs_from_source(&doc.source, path, Some(&mod_ref), &mut out, &mut seen);
    }

    out
}

fn collect_fn_sigs_from_source(
    source: &str,
    path: &str,
    module_prefix: Option<&str>,
    out: &mut Vec<ProjectFunctionSig>,
    seen: &mut BTreeSet<String>,
) {
    let Ok(program) = hiraku_script::parse_program(source) else {
        return;
    };
    for stmt in &program.statements {
        if let Stmt::Function {
            exported,
            name,
            parameters,
            return_type,
            span,
            ..
        } = stmt
        {
            if module_prefix.is_some() && !*exported {
                continue;
            }
            let call_name = match module_prefix {
                Some(prefix) if !prefix.is_empty() => format!("{prefix}.{name}"),
                _ => name.clone(),
            };
            if !seen.insert(call_name.clone()) {
                continue;
            }
            let line = source[..span.start.min(source.len())]
                .bytes()
                .filter(|&b| b == b'\n')
                .count()
                + 1;
            let params = parameters
                .iter()
                .map(|p| ProjectParamSig {
                    name: p.name.clone(),
                    type_name: p
                        .ty
                        .as_ref()
                        .map(format_type_expr)
                        .unwrap_or_else(|| "Any".into()),
                })
                .collect();
            let ret = return_type
                .as_ref()
                .map(format_type_expr)
                .unwrap_or_else(|| "Unit".into());
            out.push(ProjectFunctionSig {
                call_name,
                source_path: Some(path.to_string()),
                line: Some(line),
                params,
                return_type: ret,
                is_builtin: false,
            });
            // Also register bare name for destructured imports (`let .{ beginAdvUi } = @...`)
            if module_prefix.is_some() && seen.insert(name.clone()) {
                let mut bare = out.last().unwrap().clone();
                bare.call_name = name.clone();
                out.push(bare);
            }
        }
    }
}

fn builtin_action_signatures() -> Vec<ProjectFunctionSig> {
    let mk = |call_name: &str, params: &[(&str, &str)], return_type: &str| ProjectFunctionSig {
        call_name: call_name.to_string(),
        source_path: None,
        line: None,
        params: params
            .iter()
            .map(|(n, t)| ProjectParamSig {
                name: (*n).to_string(),
                type_name: (*t).to_string(),
            })
            .collect(),
        return_type: return_type.to_string(),
        is_builtin: true,
    };
    vec![
        // Dialogue & Narration
        mk("say", &[("speaker", "TextTemplate"), ("text", "TextTemplate")], "Unit"),
        mk("sayLine", &[("speaker", "TextTemplate"), ("text", "TextTemplate")], "Unit"),
        mk("presentDialogue", &[("speaker", "TextTemplate"), ("text", "TextTemplate")], "Unit"),
        mk("narrate", &[("text", "TextTemplate")], "Unit"),
        mk(
            "sayWithReading",
            &[
                ("speaker", "TextTemplate"),
                ("text", "TextTemplate"),
                ("reading", "String"),
                ("language", "String"),
                ("summary", "String?"),
            ],
            "Unit",
        ),
        mk(
            "sayLineWithReading",
            &[
                ("speaker", "TextTemplate"),
                ("text", "TextTemplate"),
                ("reading", "String"),
                ("language", "String"),
                ("summary", "String?"),
            ],
            "Unit",
        ),
        mk(
            "presentDialogueWithReading",
            &[
                ("speaker", "TextTemplate"),
                ("text", "TextTemplate"),
                ("reading", "String"),
                ("language", "String"),
                ("summary", "String?"),
            ],
            "Unit",
        ),
        // UI & Printer
        mk("ui.set", &[("role", "UiRole"), ("screen", "UiComponent")], "Unit"),
        mk("ui.open", &[("screen", "UiComponent"), ("args", "Record")], "Any"),
        mk("ui.mount", &[("screen", "UiComponent"), ("props", "Record")], "UiMountBuilder"),
        mk("printer.show", &[], "Unit"),
        mk("printer.hide", &[], "PrinterHideBuilder"),
        mk("printer.clear", &[], "Unit"),
        mk("printer.keep", &[], "Unit"),
        mk("printer.speed", &[("multiplier", "Float")], "Unit"),
        mk("printer.waitForReveal", &[("count", "Int")], "PrinterRevealOperation"),
        // Story Control & Input
        mk("story.input", &[("options", "InputPatch")], "Unit"),
        mk("story.sceneTitles", &[("titles", "List<String>")], "Unit"),
        mk("story.markScene", &[], "Unit"),
        mk("story.markOrigin", &[], "Unit"),
        // Audio & Playback
        mk("audio.stopVoice", &[], "Unit"),
        mk("audio.pauseVoice", &[], "Unit"),
        mk("audio.resumeVoice", &[], "Unit"),
        mk("playback.playGuide", &[("name", "String")], "Unit"),
        // Profile & Storage
        mk("profile.write", &[("key", "String"), ("value", "Any")], "Unit"),
        mk("profile.read", &[("key", "String")], "Any?"),
        mk("storage.save", &[("slot", "String")], "Unit"),
        mk("storage.load", &[("slot", "String")], "Unit"),
        mk("storage.delete", &[("slot", "String")], "Unit"),
        mk("storage.setSuspendSlot", &[("slot", "String")], "Unit"),
        mk("storage.exists", &[("slot", "String")], "Bool"),
        mk("storage.thumbnail", &[("slot", "String")], "String?"),
        mk("storage.problem", &[("slot", "String")], "String?"),
        // Stage, Scene, Display & System
        mk("stage.open", &[("path", "String")], "StageLoadBuilder"),
        mk("scene.startShake", &[("x", "Float"), ("y", "Float"), ("interval", "Duration")], "Unit"),
        mk("scene.stopShake", &[], "Unit"),
        mk("display.screenEffects", &[], "Bool"),
        mk("randomInt", &[("min", "Int"), ("max", "Int")], "Int"),
        mk("adjustSetting", &[("name", "String"), ("delta", "Float")], "Unit"),
        mk("exit", &[], "Unit"),
        mk("log", &[("message", "String")], "Unit"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::command_list::parse_command_list;

    #[test]
    fn analyzes_adjacent_and_cross_row_task_bindings() {
        let src = concat!(
            "let reveal = scene.revealComposition().time(2000ms)\n",
            "reveal.await()\n",
            "let trans = par {\n",
            "    bg(\"sky\").time(0ms)\n",
            "}\n",
            "\"Alice\": \"Wait for it...\"\n",
            "trans.await()\n",
        );
        let (cmds, err) = parse_command_list(src);
        assert!(err.is_none(), "parse err: {err:?}");
        let analysis = analyze_task_bindings(&cmds);
        assert_eq!(analysis.tasks.len(), 2);
        assert!(analysis.tasks[0].is_adjacent_single_use);
        assert!(!analysis.tasks[1].is_adjacent_single_use);
        assert_eq!(analysis.deferred_spans.len(), 1);
        assert!(analysis.invalid_order_awaits.is_empty());
        assert!(analysis.unresolved_awaits.is_empty());
    }

    #[test]
    fn adjacent_single_use_detection_respects_reused_handles_and_scales_linearly() {
        let mut src = String::with_capacity(64 * 1024);
        for i in 0..800 {
            src.push_str(&format!(
                "let t_{i} = scene.curtain(0).time(100ms)\nt_{i}.await()\n"
            ));
        }
        // Reused handle referenced elsewhere must NOT be folded as adjacent single-use.
        src.push_str("let shared_task = scene.curtain(1).time(100ms)\nshared_task.await()\n");
        src.push_str("log(shared_task)\n");

        let (cmds, err) = parse_command_list(&src);
        assert!(err.is_none(), "parse err: {err:?}");
        let start = bevy::platform::time::Instant::now();
        let analysis = analyze_task_bindings(&cmds);
        let elapsed = start.elapsed();

        assert_eq!(analysis.tasks.len(), 801);
        assert_eq!(analysis.folded_consumer_cmds.len(), 800);
        assert!(!analysis.tasks[800].is_adjacent_single_use);
        assert!(
            elapsed.as_millis() < 250,
            "analyze_task_bindings took too long ({elapsed:?}) on 801 tasks / {} commands",
            cmds.len()
        );
    }

    #[test]
    fn builtin_action_signatures_include_fixed_profile_read_and_story_apis() {
        let sigs = builtin_action_signatures();
        let find = |name: &str| {
            sigs.iter()
                .find(|s| s.call_name == name)
                .unwrap_or_else(|| panic!("missing builtin signature `{name}`"))
        };
        let profile_read = find("profile.read");
        assert_eq!(profile_read.params.len(), 1, "B8: profile.read takes 1 arg (key)");
        assert_eq!(profile_read.params[0].name, "key");
        assert_eq!(profile_read.return_type, "Any?");

        assert_eq!(find("log").params.len(), 1);
        assert_eq!(find("exit").params.len(), 0);
        assert_eq!(find("adjustSetting").params.len(), 2);
        assert_eq!(find("story.markScene").params.len(), 0);
        assert_eq!(find("story.markOrigin").params.len(), 0);
        assert_eq!(find("story.sceneTitles").params.len(), 1);
        assert_eq!(find("story.input").params.len(), 1);
        assert_eq!(find("playback.playGuide").params.len(), 1);
        assert_eq!(find("printer.waitForReveal").params.len(), 1);
        assert_eq!(find("printer.speed").params[0].name, "multiplier");
        assert_eq!(find("audio.stopVoice").params.len(), 0);
        assert_eq!(find("audio.pauseVoice").params.len(), 0);
        assert_eq!(find("audio.resumeVoice").params.len(), 0);
        assert_eq!(find("storage.setSuspendSlot").params.len(), 1);
        assert_eq!(find("display.screenEffects").return_type, "Bool");
        assert_eq!(find("storage.exists").return_type, "Bool");
        assert_eq!(find("narrate").params.len(), 1);
        assert_eq!(find("sayWithReading").params.len(), 5);
    }
}
