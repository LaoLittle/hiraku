//! Story Flow Node Graph extracted from project `.hks` files and `story.goto` / `story.call` edges.
//!
//! Mirrors Naninovel's Story Graph:
//! - Standalone scripts appear as Script cards with leading doc comments and branch ports.
//! - Scripts sharing a subfolder (e.g. `scripts/route_a/day1.hks`, `day2.hks`) are grouped
//!   into Folder Group cards (`route_a -> [day1, day2]`).
//! - Conditional transitions (inside `choice` / `option` / `if`) are flagged `conditional = true`
//!   so the GPU Bezier renderer draws them as dashed green curves, while direct transitions
//!   draw as solid light-grey curves.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use bevy::math::Vec2;
use hiraku_script::ast::{BinaryOp, Expr, ExprKind, Program, Stmt};

/// Cached per-script AST & metadata used to rebuild the Story Graph incrementally
/// without re-parsing unchanged scripts across large projects.
#[derive(Clone)]
pub struct CachedScriptAnalysis {
    pub is_story_script: bool,
    pub description: String,
    pub has_links: bool,
    pub program: Option<Arc<Program>>,
}

impl CachedScriptAnalysis {
    pub fn from_source(path: &str, source: &str) -> Self {
        let is_story_script = path.ends_with(".hks")
            && !is_ui_script_source(source)
            && !is_library_module(source);
        if !is_story_script {
            return Self {
                is_story_script: false,
                description: String::new(),
                has_links: false,
                program: None,
            };
        }
        let has_links = source.contains("story.goto")
            || source.contains("story.call")
            || source.contains("onExpire");
        let needs_ast = has_links || source.contains("while");
        let program = if needs_ast {
            hiraku_script::parse_program(source).ok().map(Arc::new)
        } else {
            None
        };
        Self {
            is_story_script: true,
            description: leading_description(source),
            has_links,
            program,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BasicBlockKind {
    Sequence,
    Branch,
    Choice,
    Loop,
    Exit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GraphNodeKind {
    Script {
        path: String,
    },
    Folder {
        folder: String,
        scripts: Vec<String>,
    },
    Block {
        script_path: String,
        block_kind: BasicBlockKind,
        start_line: usize,
        end_line: usize,
        statement_count: usize,
        preview_lines: Vec<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrossBlockTaskLink {
    pub handle: String,
    pub tag: String,
    pub color_index: usize,
    pub producer_block_id: String,
    pub consumer_block_id: String,
    pub producer_line: usize,
    pub consumer_line: usize,
    pub producer_cmd_idx: usize,
    pub consumer_cmd_idx: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockTaskChip {
    pub handle: String,
    pub tag: String,
    pub color_index: usize,
    pub is_producer: bool,
    pub paired_block_id: String,
    pub paired_line: usize,
    pub paired_cmd_idx: usize,
}

#[derive(Clone, Debug)]
pub struct GraphNodeData {
    pub id: String,
    pub title: String,
    pub description: String,
    pub kind: GraphNodeKind,
    pub position: Vec2,
    /// Outgoing ports displayed directly inside this node (ordered top-to-bottom).
    pub outgoing_ports: Vec<GraphPortData>,
    /// Cross-block deferred async task chips (`↗ #1` on producer, `⏳ #1` on consumer).
    pub task_chips: Vec<BlockTaskChip>,
}

const PORTAL_INDEGREE_THRESHOLD: usize = 4;

#[derive(Clone, Debug)]
pub struct GraphPortData {
    pub port_index: usize,
    pub source_script: String,
    /// 1-based line number of the originating `story.goto` / `story.call` statement (`0` if synthetic).
    pub source_line: usize,
    pub target_script: String,
    pub target_node_id: String,
    pub target_label: String,
    pub condition_summary: Option<String>,
    /// Intermediate `story.call(...)` targets folded into this option's primary exit.
    pub via_calls: Vec<String>,
    pub is_call: bool,
    /// True when the `story.goto("")` / `story.call("")` target is currently empty/unconnected.
    pub is_unconnected: bool,
    /// True when this edge is part of a folded sequential `story.call` playlist chain
    /// (e.g. `entry ⇢ adv01 ⇢ adv02 ⇢ ...`) and should remain visible by default.
    pub is_sequence_chain: bool,
    pub conditional: bool,
    /// True when targeting an entry/startup script or a high-indegree hub (portal):
    /// displayed as a compact clickable badge without drawing a cluttering wire across the graph.
    pub is_entry_target: bool,
}

#[derive(Clone, Debug)]
pub struct GraphEdge {
    pub id: usize,
    pub source_node_id: String,
    pub source_port_index: usize,
    pub target_node_id: String,
    pub target_script: String,
    pub conditional: bool,
    pub is_call: bool,
    pub is_sequence_chain: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnreachableCodeWarning {
    pub path: String,
    pub line: usize,
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GraphGroupKind {
    Loop,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphGroupFrame {
    pub id: String,
    pub title: String,
    pub kind: GraphGroupKind,
    /// Nesting depth (`0` = outermost group, `1` = nested inside another group, ...).
    pub depth: usize,
    /// Member node IDs visually enclosed by this frame.
    pub member_node_ids: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct StoryGraph {
    pub nodes: Vec<GraphNodeData>,
    pub edges: Vec<GraphEdge>,
    /// Mapping from canonical script path -> owning graph node ID (script or folder).
    pub script_to_node: BTreeMap<String, String>,
    /// Non-blocking visual backdrop frames (e.g. `while` / `for` loop blocks in Script CFG).
    pub groups: Vec<GraphGroupFrame>,
    /// Cross-block deferred async task links (rendered as hover/select-only arcs, excluded from layout).
    pub cross_block_tasks: Vec<CrossBlockTaskLink>,
}

impl StoryGraph {
    pub fn node(&self, id: &str) -> Option<&GraphNodeData> {
        self.nodes.iter().find(|n| n.id == id)
    }

    pub fn node_mut(&mut self, id: &str) -> Option<&mut GraphNodeData> {
        self.nodes.iter_mut().find(|n| n.id == id)
    }

    pub fn node_for_script(&self, script_path: &str) -> Option<&str> {
        self.script_to_node.get(script_path).map(String::as_str)
    }

    /// Returns the narrowest Script-level Basic Block node covering `line` (1-indexed).
    pub fn block_for_line(&self, line: usize) -> Option<&str> {
        self.nodes
            .iter()
            .filter_map(|n| match &n.kind {
                GraphNodeKind::Block {
                    start_line,
                    end_line,
                    ..
                } if line >= *start_line && line <= *end_line => {
                    Some((end_line.saturating_sub(*start_line), n.id.as_str()))
                }
                _ => None,
            })
            .min_by_key(|(span_len, _)| *span_len)
            .map(|(_, id)| id)
    }
}

struct ExtractedLink {
    target_script: String,
    condition: Option<String>,
    via_calls: Vec<String>,
    is_call: bool,
    source_line: usize,
}

/// Returns true if a `.hks` source exports at least one `global fn ... -> UiNode`.
pub fn is_ui_script_source(source: &str) -> bool {
    if !source.contains("UiNode") {
        return false;
    }
    hiraku_script::parse_program(source)
        .is_ok_and(|program| hiraku_ui::has_ui_component_exports(&program))
}

/// Flatten a `@...` module reference expression (`@adv02`, `@ch01.adv01`, `@super.entry`,
/// `@root.scripts.ch02.adv01`) into its anchor and dot-separated path segments.
pub fn flatten_at_module_ref(expr: &Expr) -> Option<(hiraku_script::ast::ModuleAnchor, Vec<String>)> {
    match &expr.kind {
        ExprKind::ModuleRef { anchor, name } => {
            let mut segs = Vec::new();
            if let Some(n) = name {
                segs.push(n.clone());
            }
            Some((*anchor, segs))
        }
        ExprKind::Member { object, name } => {
            let (anchor, mut segs) = flatten_at_module_ref(object)?;
            segs.push(name.clone());
            Some((anchor, segs))
        }
        _ => None,
    }
}

/// Format an AST navigation argument (`@ch01.adv01`, `@super.entry`, `@root.entry`)
/// into its raw target spelling.
pub fn extract_nav_target(expr: &Expr) -> Option<String> {
    if let Some((anchor, segments)) = flatten_at_module_ref(expr) {
        let mut out = String::from("@");
        match anchor {
            hiraku_script::ast::ModuleAnchor::Local => {}
            hiraku_script::ast::ModuleAnchor::Root => {
                out.push_str("root");
                if !segments.is_empty() {
                    out.push('.');
                }
            }
            hiraku_script::ast::ModuleAnchor::Super => {
                out.push_str("super");
                if !segments.is_empty() {
                    out.push('.');
                }
            }
        }
        out.push_str(&segments.join("."));
        return Some(out);
    }
    match &expr.kind {
        ExprKind::ModuleValue(canonical) => Some(format!("@root.{canonical}")),
        ExprKind::String { value, .. } if value.trim().is_empty() => Some(String::new()),
        _ => None,
    }
}

/// Returns true when a `.hks` file is a pure declaration-only data/helper module
/// (only `global`/`fn`/`struct`/`enum`/`type` declarations and static `@` bindings,
/// with zero top-level imperative statements).
pub fn is_library_module(source: &str) -> bool {
    let Ok(program) = hiraku_script::parse_program(source) else {
        return false;
    };
    if program.statements.is_empty() {
        return false;
    }
    let has_export = program.statements.iter().any(|stmt| {
        matches!(
            stmt,
            Stmt::Struct { exported: true, .. }
                | Stmt::Enum { exported: true, .. }
                | Stmt::TypeAlias { exported: true, .. }
                | Stmt::Function { exported: true, .. }
                | Stmt::Global { .. }
        )
    });
    has_export
        && program.statements.iter().all(|stmt| {
            matches!(
                stmt,
                Stmt::Struct { .. }
                    | Stmt::Enum { .. }
                    | Stmt::TypeAlias { .. }
                    | Stmt::Function { .. }
                    | Stmt::Extend { .. }
                    | Stmt::Protocol { .. }
                    | Stmt::Property { .. }
                    | Stmt::Global { .. }
                    | Stmt::LetDestructure { .. }
                    | Stmt::Let {
                        mutable: false,
                        type_annotation: None,
                        ..
                    }
            )
        })
}

/// Builds a Story Flow Graph from all story `.hks` documents, preserving existing
/// custom node positions when provided.
pub fn build_story_graph(
    documents: &BTreeMap<String, String>,
    startup_script: &str,
    preserved_positions: &BTreeMap<String, Vec2>,
) -> StoryGraph {
    let cache: BTreeMap<String, CachedScriptAnalysis> = documents
        .iter()
        .map(|(p, src)| (p.clone(), CachedScriptAnalysis::from_source(p, src)))
        .collect();
    build_story_graph_cached(
        |p| documents.get(p).map(String::as_str),
        &cache,
        startup_script,
        preserved_positions,
    )
    .0
}

/// Incremental Story Flow Graph builder using pre-parsed per-script `CachedScriptAnalysis`.
///
/// Computes `may_return` once from cached ASTs, extracts transitions without re-parsing,
/// and skips full Sugiyama auto-layout whenever preserved node positions already cover the graph.
pub fn build_story_graph_cached<'a>(
    source_for: impl Fn(&str) -> Option<&'a str>,
    cache: &BTreeMap<String, CachedScriptAnalysis>,
    startup_script: &str,
    preserved_positions: &BTreeMap<String, Vec2>,
) -> (StoryGraph, BTreeMap<String, bool>) {
    // Include only playable story scripts (exclude `.ui.hks` and `module` library scripts).
    let story_paths: Vec<String> = cache
        .iter()
        .filter(|(_, entry)| entry.is_story_script)
        .map(|(p, _)| p.clone())
        .collect();

    // Map normalized module names (`scripts.b101_end`) back to actual disk paths
    // (`scripts/b101-end.hks`) so hyphenated filenames resolve identically to underscore refs.
    let module_to_path: BTreeMap<String, String> = cache
        .keys()
        .filter_map(|p| {
            hiraku_script::project::canonical_module_name(p)
                .ok()
                .map(|m| (m, p.clone()))
        })
        .collect();

    // 1. Compute interprocedural may-return reachability once from cached ASTs and extract
    //    AST transitions so Folder cards can order inline script previews in CFG order.
    let may_return = compute_script_may_return_cached(cache);
    let mut raw_links_by_script: BTreeMap<String, Vec<ExtractedLink>> = BTreeMap::new();
    for path in &story_paths {
        let mut links = if let (Some(src), Some(entry)) = (source_for(path), cache.get(path)) {
            extract_script_links_cached(path, src, entry, &may_return)
        } else {
            Vec::new()
        };
        canonicalize_link_targets(&mut links, &module_to_path);
        raw_links_by_script.insert(path.clone(), links);
    }

    // Track scripts referenced from outside their own folder so CFG ordering knows true folder entries.
    let mut externally_entered: BTreeSet<String> = BTreeSet::new();
    for (src_path, links) in &raw_links_by_script {
        let src_folder = nested_story_folder(src_path);
        for link in links {
            let dst_folder = nested_story_folder(&link.target_script);
            if dst_folder.is_some() && dst_folder != src_folder {
                externally_entered.insert(link.target_script.clone());
            }
        }
    }

    // Group scripts inside nested subfolders like `scripts/route_a/day1.hks` -> folder `route_a`.
    let mut folder_groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut standalone_scripts: Vec<String> = Vec::new();

    for path in &story_paths {
        if let Some(folder) = nested_story_folder(path) {
            folder_groups.entry(folder).or_default().push(path.clone());
        } else {
            standalone_scripts.push(path.clone());
        }
    }

    let mut nodes: Vec<GraphNodeData> = Vec::new();
    let mut script_to_node: BTreeMap<String, String> = BTreeMap::new();

    // 2. Standalone script nodes.
    for path in &standalone_scripts {
        let node_id = format!("script:{path}");
        script_to_node.insert(path.clone(), node_id.clone());
        let description = cache
            .get(path)
            .map(|e| e.description.clone())
            .unwrap_or_default();
        nodes.push(GraphNodeData {
            id: node_id,
            title: display_script_name(path),
            description,
            kind: GraphNodeKind::Script { path: path.clone() },
            position: Vec2::ZERO,
            outgoing_ports: Vec::new(),
            task_chips: Vec::new(),
        });
    }

    // 3. Folder group nodes (scripts ordered by cycle-safe CFG execution order).
    for (folder, raw_scripts) in folder_groups {
        let scripts = order_folder_scripts_by_cfg(
            raw_scripts,
            &raw_links_by_script,
            &externally_entered,
            startup_script,
        );
        let node_id = format!("folder:{folder}");
        for s in &scripts {
            script_to_node.insert(s.clone(), node_id.clone());
        }
        let title = pretty_folder_title(&folder);
        nodes.push(GraphNodeData {
            id: node_id,
            title,
            description: format!("{} scripts", scripts.len()),
            kind: GraphNodeKind::Folder { folder, scripts },
            position: Vec2::ZERO,
            outgoing_ports: Vec::new(),
            task_chips: Vec::new(),
        });
    }

    let mut edges: Vec<GraphEdge> = Vec::new();

    // Identify entry scripts (startup script, any direct unconditional target of startup,
    // and scripts named `entry.hks`). Transitions targeting these render as compact `goto entry`
    // badges without drawing cluttering wires back across the graph.
    let mut entry_targets: BTreeSet<String> = BTreeSet::new();
    entry_targets.insert(startup_script.to_string());
    if let Some(startup_links) = raw_links_by_script.get(startup_script) {
        let direct_gotos: Vec<&str> = startup_links
            .iter()
            .filter(|l| !l.is_call && l.condition.is_none())
            .map(|l| l.target_script.as_str())
            .collect();
        if direct_gotos.len() == 1 {
            entry_targets.insert(direct_gotos[0].to_string());
        }
    }
    for path in &story_paths {
        // Only treat root-level `entry.hks` / `scripts/entry.hks` as a return-to-menu hub;
        // nested chapter entry scripts (e.g. `scripts/chapter01/entry.hks`) must keep their wires!
        if nested_story_folder(path).is_none()
            && Path::new(path)
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|stem| stem.eq_ignore_ascii_case("entry"))
        {
            entry_targets.insert(path.clone());
        }
    }

    // Count distinct referencing source nodes per target node so high-indegree shared hub
    // scripts (>= PORTAL_INDEGREE_THRESHOLD callers) automatically demote to compact portal badges.
    let mut incoming_sources: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for node in &nodes {
        let member_scripts: Vec<&str> = match &node.kind {
            GraphNodeKind::Script { path } => vec![path.as_str()],
            GraphNodeKind::Folder { scripts, .. } => scripts.iter().map(String::as_str).collect(),
            GraphNodeKind::Block { script_path, .. } => vec![script_path.as_str()],
        };
        for script_path in member_scripts {
            if let Some(links) = raw_links_by_script.get(script_path) {
                for link in links {
                    if let Some(target_node_id) = script_to_node.get(&link.target_script)
                        && target_node_id != &node.id
                    {
                        incoming_sources
                            .entry(target_node_id.clone())
                            .or_default()
                            .insert(node.id.clone());
                    }
                }
            }
        }
    }
    let portal_target_nodes: BTreeSet<String> = incoming_sources
        .into_iter()
        .filter(|(_, srcs)| srcs.len() >= PORTAL_INDEGREE_THRESHOLD)
        .map(|(target_id, _)| target_id)
        .collect();

    for node in &mut nodes {
        let is_folder = matches!(node.kind, GraphNodeKind::Folder { .. });
        let member_scripts: Vec<String> = match &node.kind {
            GraphNodeKind::Script { path } => vec![path.clone()],
            GraphNodeKind::Folder { scripts, .. } => scripts.clone(),
            GraphNodeKind::Block { script_path, .. } => vec![script_path.clone()],
        };
        let mut seen_dedup: BTreeSet<(String, String, Option<String>, bool, usize)> = BTreeSet::new();

        for script_path in &member_scripts {
            if let Some(links) = raw_links_by_script.get(script_path) {
                for link in links {
                    let is_unconnected = link.target_script.trim().is_empty();
                    let target_node_id = if is_unconnected {
                        String::new()
                    } else {
                        script_to_node
                            .get(&link.target_script)
                            .cloned()
                            .unwrap_or_else(|| format!("missing:{}", link.target_script))
                    };
                    // Skip internal edges within the same folder container so folder cards stay clean.
                    if !is_unconnected && target_node_id == node.id {
                        continue;
                    }
                    // For Folder nodes, collapse duplicate cross-folder links to the same target
                    // across member scripts into a single clean port instead of repeating N times.
                    let dedup_source = if is_folder && !is_unconnected {
                        String::new()
                    } else {
                        script_path.clone()
                    };
                    let dedup_line = if is_unconnected { link.source_line } else { 0 };
                    let dedup_key = (
                        dedup_source,
                        link.target_script.clone(),
                        link.condition.clone(),
                        link.is_call,
                        dedup_line,
                    );
                    if !seen_dedup.insert(dedup_key) {
                        continue;
                    }

                    let port_index = node.outgoing_ports.len();
                    let conditional = link.condition.is_some();
                    let is_entry_target = !is_unconnected
                        && (entry_targets.contains(&link.target_script)
                            || portal_target_nodes.contains(&target_node_id));
                    let target_label = if is_unconnected {
                        "(unconnected)".to_string()
                    } else {
                        compact_target_label(&link.target_script)
                    };
                    node.outgoing_ports.push(GraphPortData {
                        port_index,
                        source_script: script_path.clone(),
                        source_line: link.source_line,
                        target_script: link.target_script.clone(),
                        target_node_id: target_node_id.clone(),
                        target_label,
                        condition_summary: link.condition.clone(),
                        via_calls: link.via_calls.clone(),
                        is_call: link.is_call,
                        is_unconnected,
                        is_sequence_chain: false,
                        conditional,
                        is_entry_target,
                    });

                    if !is_unconnected
                        && !is_entry_target
                        && script_to_node.contains_key(&link.target_script)
                    {
                        edges.push(GraphEdge {
                            id: edges.len(),
                            source_node_id: node.id.clone(),
                            source_port_index: port_index,
                            target_node_id,
                            target_script: link.target_script.clone(),
                            conditional,
                            is_call: link.is_call,
                            is_sequence_chain: false,
                        });
                    }
                }
            }
        }
    }

    let mut graph = StoryGraph {
        nodes,
        edges,
        script_to_node,
        groups: Vec::new(),
        cross_block_tasks: Vec::new(),
    };

    let mut positioned_count = 0usize;
    let mut unpositioned_indices: Vec<usize> = Vec::new();
    let mut max_existing_x = 0.0_f32;
    let mut anchor_y = 60.0_f32;
    for (idx, node) in graph.nodes.iter_mut().enumerate() {
        if let Some(&pos) = preserved_positions.get(&node.id) {
            node.position = pos;
            positioned_count += 1;
            if pos.x >= max_existing_x {
                max_existing_x = pos.x;
                anchor_y = pos.y;
            }
        } else {
            unpositioned_indices.push(idx);
        }
    }

    if unpositioned_indices.is_empty() {
        // Every node already has a preserved coordinate: skip global auto-layout completely.
    } else if positioned_count == 0
        || (unpositioned_indices.len() > 3 && unpositioned_indices.len() > positioned_count)
    {
        compute_auto_layout(&mut graph, startup_script);
        for node in &mut graph.nodes {
            if let Some(&pos) = preserved_positions.get(&node.id) {
                node.position = pos;
            }
        }
    } else {
        // Place newly added unpositioned nodes cleanly beside the right edge without re-running
        // global Sugiyama layout across the entire graph.
        for (slot, idx) in unpositioned_indices.into_iter().enumerate() {
            graph.nodes[idx].position = Vec2::new(
                max_existing_x + 310.0,
                anchor_y + (slot as f32) * 160.0,
            );
        }
    }

    (graph, may_return)
}

/// Builds a Level-2 drill-down Story Graph for a single route folder (e.g. `Home > RouteA`),
/// expanding all scripts inside that folder into standalone script cards with internal edges,
/// sequential `story.call` playlist chains (`entry ⇢ adv01 ⇢ adv02 ⇢ ...`), and compact
/// external target badges.
/// Incremental Level-2 drill-down Story Graph builder using pre-parsed `CachedScriptAnalysis`.
pub fn build_folder_subgraph_cached<'a>(
    source_for: impl Fn(&str) -> Option<&'a str>,
    cache: &BTreeMap<String, CachedScriptAnalysis>,
    folder: &str,
    startup_script: &str,
    may_return: &BTreeMap<String, bool>,
    preserved_positions: Option<&BTreeMap<String, Vec2>>,
) -> StoryGraph {
    let mut member_scripts: Vec<String> = cache
        .iter()
        .filter(|(p, entry)| {
            entry.is_story_script && nested_story_folder(p).as_deref() == Some(folder)
        })
        .map(|(p, _)| p.clone())
        .collect();
    member_scripts.sort();

    let mut nodes = Vec::new();
    let mut script_to_node = BTreeMap::new();
    let mut script_to_idx = BTreeMap::new();
    for path in &member_scripts {
        let node_id = format!("script:{path}");
        script_to_node.insert(path.clone(), node_id.clone());
        script_to_idx.insert(path.clone(), nodes.len());
        let description = cache
            .get(path)
            .map(|e| e.description.clone())
            .unwrap_or_default();
        nodes.push(GraphNodeData {
            id: node_id,
            title: display_script_name(path),
            description,
            kind: GraphNodeKind::Script { path: path.clone() },
            position: Vec2::ZERO,
            outgoing_ports: Vec::new(),
            task_chips: Vec::new(),
        });
    }

    let module_to_path: BTreeMap<String, String> = cache
        .keys()
        .filter_map(|p| {
            hiraku_script::project::canonical_module_name(p)
                .ok()
                .map(|m| (m, p.clone()))
        })
        .collect();

    // Extract reachable links per member script once from cached ASTs so we can fold sequential
    // `story.call` runs cleanly before creating edges.
    let mut links_by_script: BTreeMap<String, Vec<ExtractedLink>> = BTreeMap::new();
    for path in &member_scripts {
        let mut links = if let (Some(src), Some(entry)) = (source_for(path), cache.get(path)) {
            extract_script_links_cached(path, src, entry, may_return)
        } else {
            Vec::new()
        };
        canonicalize_link_targets(&mut links, &module_to_path);
        links_by_script.insert(path.clone(), links);
    }

    // Option A: Fold consecutive unconditional in-folder `story.call(S1); story.call(S2); ...`
    // sequences into a clean linear execution chain (`driver ⇢ S1 ⇢ S2 ⇢ ... ⇢ Sk`) instead of
    // a cluttered 1-to-N star explosion.
    // Note: because `extract_script_links` already stops after any non-returning `story.call`
    // (`may_return[target] == false`), the chain stops accurately at diverging callees.
    struct ChainHop {
        from_script: String,
        to_script: String,
        step_label: String,
    }
    let mut folded_star_calls: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut chain_hops: Vec<ChainHop> = Vec::new();
    for path in &member_scripts {
        let Some(links) = links_by_script.get(path) else {
            continue;
        };
        let mut idx = 0usize;
        while idx < links.len() {
            // Collect a maximal contiguous run of unconditional in-folder `story.call` links.
            let mut run: Vec<String> = Vec::new();
            let mut seen_in_run: BTreeSet<String> = BTreeSet::new();
            while idx < links.len() {
                let link = &links[idx];
                if link.is_call
                    && link.condition.is_none()
                    && link.target_script != *path
                    && link.target_script != startup_script
                    && script_to_node.contains_key(&link.target_script)
                    && seen_in_run.insert(link.target_script.clone())
                {
                    run.push(link.target_script.clone());
                    idx += 1;
                } else {
                    break;
                }
            }
            if run.len() >= 2 {
                let driver_label = display_script_name(path);
                let suppressed = folded_star_calls.entry(path.clone()).or_default();
                for target in &run {
                    suppressed.insert(target.clone());
                }
                // Connect driver -> first scene, then each scene -> next scene in call order.
                chain_hops.push(ChainHop {
                    from_script: path.clone(),
                    to_script: run[0].clone(),
                    step_label: format!("#1 ({driver_label})"),
                });
                for step in 0..run.len() - 1 {
                    let from_s = &run[step];
                    let to_s = &run[step + 1];
                    // If `from_s` already explicitly `goto`s `to_s`, don't duplicate it with a chain hop.
                    let already_gotos = links_by_script.get(from_s).is_some_and(|fl| {
                        fl.iter().any(|l| !l.is_call && l.target_script == *to_s)
                    });
                    if !already_gotos {
                        chain_hops.push(ChainHop {
                            from_script: from_s.clone(),
                            to_script: to_s.clone(),
                            step_label: format!("#{} ({driver_label})", step + 2),
                        });
                    }
                }
            } else if run.is_empty() {
                idx += 1;
            }
        }
    }

    let mut edges = Vec::new();
    for node in &mut nodes {
        let GraphNodeKind::Script { path } = &node.kind else {
            continue;
        };
        let Some(links) = links_by_script.get(path) else {
            continue;
        };
        let suppressed = folded_star_calls.get(path);
        let mut seen = BTreeSet::new();
        for link in links {
            if link.is_call
                && link.condition.is_none()
                && suppressed.is_some_and(|s| s.contains(&link.target_script))
            {
                continue;
            }
            let is_unconnected = link.target_script.trim().is_empty();
            let dedup_line = if is_unconnected { link.source_line } else { 0 };
            let dedup_key = (
                link.target_script.clone(),
                link.condition.clone(),
                link.is_call,
                dedup_line,
            );
            if !seen.insert(dedup_key) {
                continue;
            }
            let in_folder = !is_unconnected && script_to_node.contains_key(&link.target_script);
            let target_node_id = if is_unconnected {
                String::new()
            } else {
                script_to_node
                    .get(&link.target_script)
                    .cloned()
                    .unwrap_or_else(|| format!("external:{}", link.target_script))
            };
            let port_index = node.outgoing_ports.len();
            let conditional = link.condition.is_some();
            // External cross-folder targets display as compact `goto <target>` badges (ghost chips)
            // without drawing broken wires across levels. Unconnected ports stay full draggable rows!
            let is_entry_target = !is_unconnected && (!in_folder || link.target_script == startup_script);
            let target_label = if is_unconnected {
                "(unconnected)".to_string()
            } else {
                compact_target_label(&link.target_script)
            };
            node.outgoing_ports.push(GraphPortData {
                port_index,
                source_script: path.clone(),
                source_line: link.source_line,
                target_script: link.target_script.clone(),
                target_node_id: target_node_id.clone(),
                target_label,
                condition_summary: link.condition.clone(),
                via_calls: link.via_calls.clone(),
                is_call: link.is_call,
                is_unconnected,
                is_sequence_chain: false,
                conditional,
                is_entry_target,
            });
            if in_folder && !is_entry_target {
                edges.push(GraphEdge {
                    id: edges.len(),
                    source_node_id: node.id.clone(),
                    source_port_index: port_index,
                    target_node_id,
                    target_script: link.target_script.clone(),
                    conditional,
                    is_call: link.is_call,
                    is_sequence_chain: false,
                });
            }
        }
    }

    // Materialize folded sequential `story.call` chain hops onto their source cards.
    for hop in chain_hops {
        let Some(&from_idx) = script_to_idx.get(&hop.from_script) else {
            continue;
        };
        let Some(target_node_id) = script_to_node.get(&hop.to_script).cloned() else {
            continue;
        };
        let node = &mut nodes[from_idx];
        let port_index = node.outgoing_ports.len();
        node.outgoing_ports.push(GraphPortData {
            port_index,
            source_script: hop.from_script,
            source_line: 0,
            target_script: hop.to_script.clone(),
            target_node_id: target_node_id.clone(),
            target_label: compact_target_label(&hop.to_script),
            condition_summary: Some(hop.step_label),
            via_calls: Vec::new(),
            is_call: true,
            is_unconnected: false,
            is_sequence_chain: true,
            conditional: false,
            is_entry_target: false,
        });
        edges.push(GraphEdge {
            id: edges.len(),
            source_node_id: node.id.clone(),
            source_port_index: port_index,
            target_node_id,
            target_script: hop.to_script,
            conditional: false,
            is_call: true,
            is_sequence_chain: true,
        });
    }

    // Prefer an explicit `entry.hks` inside the folder, then a script with 0 internal
    // incoming edges, falling back to the first script alphabetically.
    let incoming_targets: BTreeSet<&str> = edges.iter().map(|e| e.target_script.as_str()).collect();
    let root_script = member_scripts
        .iter()
        .find(|p| {
            Path::new(p)
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|stem| stem.eq_ignore_ascii_case("entry"))
        })
        .or_else(|| {
            member_scripts
                .iter()
                .find(|p| !incoming_targets.contains(p.as_str()))
        })
        .or_else(|| member_scripts.first())
        .map(String::as_str)
        .unwrap_or(startup_script);
    let mut graph = StoryGraph {
        nodes,
        edges,
        script_to_node,
        groups: Vec::new(),
        cross_block_tasks: Vec::new(),
    };
    if let Some(preserved) = preserved_positions {
        let mut positioned_count = 0usize;
        let mut unpositioned: Vec<usize> = Vec::new();
        let mut max_x = 0.0_f32;
        let mut anchor_y = 60.0_f32;
        for (idx, node) in graph.nodes.iter_mut().enumerate() {
            if let Some(&pos) = preserved.get(&node.id) {
                node.position = pos;
                positioned_count += 1;
                if pos.x >= max_x {
                    max_x = pos.x;
                    anchor_y = pos.y;
                }
            } else {
                unpositioned.push(idx);
            }
        }
        if unpositioned.is_empty() {
            return graph;
        }
        if positioned_count > 0
            && (unpositioned.len() <= 3 || unpositioned.len() <= positioned_count)
        {
            for (slot, idx) in unpositioned.into_iter().enumerate() {
                graph.nodes[idx].position =
                    Vec2::new(max_x + 310.0, anchor_y + (slot as f32) * 160.0);
            }
            return graph;
        }
        compute_auto_layout(&mut graph, root_script);
        for node in &mut graph.nodes {
            if let Some(&pos) = preserved.get(&node.id) {
                node.position = pos;
            }
        }
        return graph;
    }
    compute_auto_layout(&mut graph, root_script);
    graph
}

/// Lightweight block boundary descriptor matching Level-3 Script CFG nodes, used by
/// the Command List to render neutral monochrome block divider frames without running graph layout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptBlockSpan {
    pub block_id: String,
    pub title: String,
    pub start_line: usize,
    pub end_line: usize,
    pub stmt_count: usize,
}

/// Extracts Level-3 Script CFG block boundaries in appearance order without running layout
/// or reparsing commands (fast enough to run once per script open/edit).
pub fn extract_script_block_spans(
    script_path: &str,
    source: &str,
    expand_all_ifs: bool,
    may_return: &BTreeMap<String, bool>,
) -> Vec<ScriptBlockSpan> {
    let Ok(program) = hiraku_script::parse_program(source) else {
        return Vec::new();
    };
    if program.statements.is_empty() {
        return Vec::new();
    }
    let mut builder = ScriptCfgBuilder::new(script_path, source, expand_all_ifs, may_return);
    let _exits = builder.build_stmts(&program.statements, Vec::new());
    builder
        .nodes
        .into_iter()
        .filter_map(|node| match node.kind {
            GraphNodeKind::Block {
                start_line,
                end_line,
                statement_count,
                ..
            } => Some(ScriptBlockSpan {
                block_id: node.id,
                title: node.title,
                start_line,
                end_line,
                stmt_count: statement_count,
            }),
            _ => None,
        })
        .collect()
}

/// Finds the innermost `ScriptBlockSpan` covering `line` (matching `StoryGraph::block_for_line`).
pub fn innermost_block_span(spans: &[ScriptBlockSpan], line: usize) -> Option<&ScriptBlockSpan> {
    spans
        .iter()
        .filter(|b| line >= b.start_line && line <= b.end_line)
        .min_by_key(|b| b.end_line.saturating_sub(b.start_line))
}

/// Builds a Level-3 Semantic Basic Block / Control-Flow Graph for a single `.hks` script.
///
/// - Linear sequences of commands merge into compact `Sequence` blocks with line ranges & previews.
/// - `choice { option(...) { ... } }`, `if / else if / else`, and `while` form structured branch/loop
///   blocks with converging edges into subsequent statements.
/// - When `expand_all_ifs == false`, small pure-state `if` blocks (<= 3 inner statements with no
///   dialogue, choice, loop, or navigation) stay folded inside their enclosing `Sequence` block so
///   real-world scripts stay readable instead of exploding into tiny flag-check boxes.
pub fn build_script_cfg_graph(
    script_path: &str,
    source: &str,
    expand_all_ifs: bool,
    may_return: &BTreeMap<String, bool>,
) -> StoryGraph {
    let mut builder = ScriptCfgBuilder::new(script_path, source, expand_all_ifs, may_return);
    match hiraku_script::parse_program(source) {
        Ok(program) => {
            if program.statements.is_empty() {
                builder.push_empty_placeholder("Empty script");
            } else {
                let _exits = builder.build_stmts(&program.statements, Vec::new());
                if builder.nodes.is_empty() {
                    builder.push_empty_placeholder("No executable statements");
                }
            }
        }
        Err(_) => {
            builder.push_empty_placeholder("Parse error — open in Script tab to inspect");
        }
    }

    // Render outer group frames behind nested inner frames.
    builder.groups.sort_by_key(|g| g.depth);

    let mut graph = StoryGraph {
        nodes: builder.nodes,
        edges: builder.edges,
        script_to_node: BTreeMap::new(),
        groups: builder.groups,
        cross_block_tasks: Vec::new(),
    };
    populate_cross_block_task_links(&mut graph, source);
    compute_auto_layout(&mut graph, script_path);
    graph
}

/// Analyzes deferred task bindings (`let h = ...` <-> `h.await()`) and records strictly
/// cross-block links as hover/select-only metadata without adding them to `graph.edges`.
fn populate_cross_block_task_links(graph: &mut StoryGraph, source: &str) {
    let (commands, parse_err) = super::command_list::parse_command_list(source);
    if parse_err.is_some() || commands.is_empty() {
        return;
    }
    let analysis = super::async_tasks::analyze_task_bindings(&commands);
    for info in &analysis.tasks {
        if info.is_adjacent_single_use || info.consumer_cmd_indices.is_empty() {
            continue;
        }
        let Some(prod_block) = graph.block_for_line(info.producer_line).map(str::to_string) else {
            continue;
        };
        for (&consumer_cmd_idx, &consumer_line) in info
            .consumer_cmd_indices
            .iter()
            .zip(info.consumer_lines.iter())
        {
            let Some(cons_block) = graph.block_for_line(consumer_line).map(str::to_string) else {
                continue;
            };
            if prod_block == cons_block {
                continue;
            }
            graph.cross_block_tasks.push(CrossBlockTaskLink {
                handle: info.handle.clone(),
                tag: info.tag.clone(),
                color_index: info.color_index,
                producer_block_id: prod_block.clone(),
                consumer_block_id: cons_block.clone(),
                producer_line: info.producer_line,
                consumer_line,
                producer_cmd_idx: info.producer_cmd_idx,
                consumer_cmd_idx,
            });
            if let Some(prod_node) = graph.node_mut(&prod_block) {
                prod_node.task_chips.push(BlockTaskChip {
                    handle: info.handle.clone(),
                    tag: info.tag.clone(),
                    color_index: info.color_index,
                    is_producer: true,
                    paired_block_id: cons_block.clone(),
                    paired_line: consumer_line,
                    paired_cmd_idx: consumer_cmd_idx,
                });
            }
            if let Some(cons_node) = graph.node_mut(&cons_block) {
                cons_node.task_chips.push(BlockTaskChip {
                    handle: info.handle.clone(),
                    tag: info.tag.clone(),
                    color_index: info.color_index,
                    is_producer: false,
                    paired_block_id: prod_block.clone(),
                    paired_line: info.producer_line,
                    paired_cmd_idx: info.producer_cmd_idx,
                });
            }
        }
    }
}

struct CfgLineIndex {
    starts: Vec<usize>,
}

impl CfgLineIndex {
    fn new(source: &str) -> Self {
        let mut starts = vec![0usize];
        for (i, &b) in source.as_bytes().iter().enumerate() {
            if b == b'\n' {
                starts.push(i + 1);
            }
        }
        Self { starts }
    }

    fn line_at(&self, byte_offset: usize) -> usize {
        self.starts.partition_point(|&s| s <= byte_offset).max(1)
    }
}

#[derive(Clone, Debug)]
struct PendingExit {
    from_node: usize,
    label: String,
    condition: Option<String>,
    conditional: bool,
    is_call: bool,
}

struct CfgLoopFrame {
    loop_node: usize,
    break_exits: Vec<PendingExit>,
}

struct ScriptCfgBuilder<'a> {
    script_path: &'a str,
    source: &'a str,
    lines: CfgLineIndex,
    expand_all_ifs: bool,
    may_return: &'a BTreeMap<String, bool>,
    nodes: Vec<GraphNodeData>,
    edges: Vec<GraphEdge>,
    groups: Vec<GraphGroupFrame>,
    seq_counter: usize,
    branch_counter: usize,
    choice_counter: usize,
    loop_counter: usize,
    loop_depth: usize,
    loop_frames: Vec<CfgLoopFrame>,
}

impl<'a> ScriptCfgBuilder<'a> {
    fn new(
        script_path: &'a str,
        source: &'a str,
        expand_all_ifs: bool,
        may_return: &'a BTreeMap<String, bool>,
    ) -> Self {
        Self {
            script_path,
            source,
            lines: CfgLineIndex::new(source),
            expand_all_ifs,
            may_return,
            nodes: Vec::new(),
            edges: Vec::new(),
            groups: Vec::new(),
            seq_counter: 0,
            branch_counter: 0,
            choice_counter: 0,
            loop_counter: 0,
            loop_depth: 0,
            loop_frames: Vec::new(),
        }
    }

    fn push_empty_placeholder(&mut self, desc: &str) {
        self.nodes.push(GraphNodeData {
            id: "block:0".to_string(),
            title: display_script_name(self.script_path),
            description: desc.to_string(),
            kind: GraphNodeKind::Block {
                script_path: self.script_path.to_string(),
                block_kind: BasicBlockKind::Sequence,
                start_line: 1,
                end_line: 1,
                statement_count: 0,
                preview_lines: Vec::new(),
            },
            position: Vec2::ZERO,
            outgoing_ports: Vec::new(),
            task_chips: Vec::new(),
        });
    }

    fn add_block(
        &mut self,
        title: String,
        description: String,
        block_kind: BasicBlockKind,
        start_line: usize,
        end_line: usize,
        statement_count: usize,
        preview_lines: Vec<String>,
    ) -> usize {
        let idx = self.nodes.len();
        self.nodes.push(GraphNodeData {
            id: format!("block:{idx}"),
            title,
            description,
            kind: GraphNodeKind::Block {
                script_path: self.script_path.to_string(),
                block_kind,
                start_line,
                end_line: end_line.max(start_line),
                statement_count,
                preview_lines,
            },
            position: Vec2::ZERO,
            outgoing_ports: Vec::new(),
            task_chips: Vec::new(),
        });
        idx
    }

    fn connect_exit(&mut self, exit: PendingExit, target_node: usize) {
        let source_node_id = self.nodes[exit.from_node].id.clone();
        let target_node_id = self.nodes[target_node].id.clone();
        let port_index = self.nodes[exit.from_node].outgoing_ports.len();
        self.nodes[exit.from_node]
            .outgoing_ports
            .push(GraphPortData {
                port_index,
                source_script: self.script_path.to_string(),
                source_line: 0,
                target_script: target_node_id.clone(),
                target_node_id: target_node_id.clone(),
                target_label: exit.label,
                condition_summary: exit.condition,
                via_calls: Vec::new(),
                is_call: exit.is_call,
                is_unconnected: false,
                is_sequence_chain: false,
                conditional: exit.conditional,
                is_entry_target: false,
            });
        self.edges.push(GraphEdge {
            id: self.edges.len(),
            source_node_id,
            source_port_index: port_index,
            target_node_id: target_node_id.clone(),
            target_script: target_node_id,
            conditional: exit.conditional,
            is_call: exit.is_call,
            is_sequence_chain: false,
        });
    }

    fn connect_all(&mut self, incoming: Vec<PendingExit>, target_node: usize) {
        for exit in incoming {
            self.connect_exit(exit, target_node);
        }
    }

    fn add_external_portal(
        &mut self,
        node_idx: usize,
        target_script: String,
        is_call: bool,
        condition: Option<String>,
    ) {
        let already = self.nodes[node_idx].outgoing_ports.iter().any(|p| {
            p.is_entry_target && p.target_script == target_script && p.is_call == is_call
        });
        if already {
            return;
        }
        let port_index = self.nodes[node_idx].outgoing_ports.len();
        let label = compact_target_label(&target_script);
        self.nodes[node_idx].outgoing_ports.push(GraphPortData {
            port_index,
            source_script: self.script_path.to_string(),
            source_line: 0,
            target_script: target_script.clone(),
            target_node_id: format!("external:{target_script}"),
            target_label: label,
            condition_summary: condition,
            via_calls: Vec::new(),
            is_call,
            is_unconnected: target_script.trim().is_empty(),
            is_sequence_chain: false,
            conditional: false,
            is_entry_target: true,
        });
    }

    fn build_stmts(&mut self, stmts: &[Stmt], mut incoming: Vec<PendingExit>) -> Vec<PendingExit> {
        let mut idx = 0usize;
        while idx < stmts.len() {
            // 1. Check if this statement is a structured control-flow split (`choice`, `if`, `while`).
            if let Some(choice_info) = extract_choice_stmt(&stmts[idx]) {
                let (span_start, span_end) = stmt_byte_span(&stmts[idx]);
                let start_line = self.lines.line_at(span_start);
                let end_line = self.lines.line_at(span_end.saturating_sub(1).max(span_start));
                self.choice_counter += 1;
                let title = if choice_info.prompt.is_empty() {
                    format!("Choice #{}", self.choice_counter)
                } else {
                    format!("Choice: {}", truncate_cfg_text(&choice_info.prompt, 22))
                };
                let desc = format!(
                    "L{start_line}–L{end_line} · {} options",
                    choice_info.options.len()
                );
                let choice_node = self.add_block(
                    title,
                    desc,
                    BasicBlockKind::Choice,
                    start_line,
                    end_line,
                    choice_info.options.len(),
                    Vec::new(),
                );
                self.connect_all(incoming, choice_node);

                let mut merged_exits = Vec::new();
                for opt in choice_info.options {
                    let opt_label = truncate_cfg_text(&opt.label, 24);
                    let opt_entry = PendingExit {
                        from_node: choice_node,
                        label: opt_label,
                        condition: opt.enable.map(|e| format!("if {e}")),
                        conditional: true,
                        is_call: false,
                    };
                    if opt.body.is_empty() {
                        merged_exits.push(opt_entry);
                    } else {
                        let body_exits = self.build_stmts(opt.body, vec![opt_entry]);
                        merged_exits.extend(body_exits);
                    }
                }
                incoming = merged_exits;
                idx += 1;
                continue;
            }

            if let Some(Expr {
                kind: ExprKind::If { condition, then_block, else_block },
                span,
            }) = split_if(&stmts[idx], self.expand_all_ifs)
            {
                let start_line = self.lines.line_at(span.start);
                let end_line = self.lines.line_at(span.end.saturating_sub(1).max(span.start));
                let cond_str = slice_trimmed(self.source, condition.span.start..condition.span.end);
                self.branch_counter += 1;
                let title = format!("If #{}", self.branch_counter);
                let desc = format!("L{start_line}–L{end_line}");
                let preview = vec![format!("if {}", truncate_cfg_text(&cond_str, 34))];
                let branch_node = self.add_block(
                    title,
                    desc,
                    BasicBlockKind::Branch,
                    start_line,
                    end_line,
                    1,
                    preview,
                );
                self.connect_all(incoming, branch_node);

                // Flatten `if / else if / else` chain onto this Branch node's outgoing ports.
                let mut merged_exits = Vec::new();
                let mut cur_cond = cond_str;
                let mut cur_then: &[Stmt] = &then_block.statements;
                let mut cur_else: Option<&hiraku_script::ast::Block> = else_block.as_ref();
                let mut arm_idx = 0usize;

                loop {
                    let arm_label = if arm_idx == 0 {
                        "then".to_string()
                    } else {
                        format!("else if #{arm_idx}")
                    };
                    let arm_entry = PendingExit {
                        from_node: branch_node,
                        label: arm_label,
                        condition: Some(truncate_cfg_text(&cur_cond, 30)),
                        conditional: true,
                        is_call: false,
                    };
                    if cur_then.is_empty() {
                        merged_exits.push(arm_entry);
                    } else {
                        let arm_exits = self.build_stmts(cur_then, vec![arm_entry]);
                        merged_exits.extend(arm_exits);
                    }

                    match cur_else {
                        Some(eb)
                            if let [Stmt::Expr(Expr {
                                kind: ExprKind::If {
                                    condition: nc,
                                    then_block: nt,
                                    else_block: ne,
                                },
                                ..
                            })] = eb.statements.as_slice() =>
                        {
                            cur_cond = slice_trimmed(self.source, nc.span.start..nc.span.end);
                            cur_then = &nt.statements;
                            cur_else = ne.as_ref();
                            arm_idx += 1;
                        }
                        Some(eb) => {
                            let else_entry = PendingExit {
                                from_node: branch_node,
                                label: "else".to_string(),
                                condition: None,
                                conditional: true,
                                is_call: false,
                            };
                            if eb.statements.is_empty() {
                                merged_exits.push(else_entry);
                            } else {
                                let else_exits =
                                    self.build_stmts(&eb.statements, vec![else_entry]);
                                merged_exits.extend(else_exits);
                            }
                            break;
                        }
                        None => {
                            // No `else` clause: false path falls through to next statement.
                            merged_exits.push(PendingExit {
                                from_node: branch_node,
                                label: "else (skip)".to_string(),
                                condition: None,
                                conditional: true,
                                is_call: false,
                            });
                            break;
                        }
                    }
                }

                if matches!(stmts[idx], Stmt::Return { .. }) && !merged_exits.is_empty() {
                    let exit = self.add_block(
                        "Return".to_string(),
                        format!("L{end_line}"),
                        BasicBlockKind::Exit,
                        end_line,
                        end_line,
                        1,
                        vec!["return".to_string()],
                    );
                    self.connect_all(merged_exits, exit);
                    return Vec::new();
                }
                incoming = merged_exits;
                idx += 1;
                continue;
            }

            if let Stmt::While {
                condition,
                body,
                span,
            } = &stmts[idx]
            {
                let start_line = self.lines.line_at(span.start);
                let end_line = self.lines.line_at(span.end.saturating_sub(1).max(span.start));
                let cond_str = slice_trimmed(self.source, condition.span.start..condition.span.end);
                let is_infinite = matches!(condition.kind, ExprKind::Bool(true));
                self.loop_counter += 1;
                let loop_id = self.loop_counter;
                let current_depth = self.loop_depth;
                let start_node_count = self.nodes.len();
                let loop_node = self.add_block(
                    format!("Loop #{loop_id}"),
                    format!("L{start_line}–L{end_line}"),
                    BasicBlockKind::Loop,
                    start_line,
                    end_line,
                    body.statements.len(),
                    vec![format!("while {}", truncate_cfg_text(&cond_str, 32))],
                );
                self.connect_all(incoming, loop_node);

                let body_entry = PendingExit {
                    from_node: loop_node,
                    label: "body".to_string(),
                    condition: (!is_infinite).then(|| truncate_cfg_text(&cond_str, 28)),
                    conditional: true,
                    is_call: false,
                };
                self.loop_frames.push(CfgLoopFrame {
                    loop_node,
                    break_exits: Vec::new(),
                });
                if !body.statements.is_empty() {
                    self.loop_depth += 1;
                    let body_exits = self.build_stmts(&body.statements, vec![body_entry]);
                    self.loop_depth = self.loop_depth.saturating_sub(1);
                    for mut back in body_exits {
                        back.label = "repeat".to_string();
                        back.conditional = true;
                        back.is_call = true;
                        self.connect_exit(back, loop_node);
                    }
                }
                let break_exits = self
                    .loop_frames
                    .pop()
                    .map(|frame| frame.break_exits)
                    .unwrap_or_default();
                let member_node_ids: Vec<String> = self.nodes[start_node_count..]
                    .iter()
                    .map(|n| n.id.clone())
                    .collect();
                self.groups.push(GraphGroupFrame {
                    id: format!("loop_frame:{loop_id}"),
                    title: format!("while {}", truncate_cfg_text(&cond_str, 34)),
                    kind: GraphGroupKind::Loop,
                    depth: current_depth,
                    member_node_ids,
                });

                let mut after_loop = if is_infinite {
                    Vec::new()
                } else {
                    vec![PendingExit {
                        from_node: loop_node,
                        label: "exit loop".to_string(),
                        condition: None,
                        conditional: true,
                        is_call: false,
                    }]
                };
                after_loop.extend(break_exits);
                incoming = after_loop;
                idx += 1;
                continue;
            }

            if let Stmt::WhileLet {
                clauses,
                body,
                span,
            } = &stmts[idx]
            {
                let start_line = self.lines.line_at(span.start);
                let end_line = self.lines.line_at(span.end.saturating_sub(1).max(span.start));
                let clauses_str = clauses
                    .first()
                    .zip(clauses.last())
                    .map(|(first, last)| {
                        slice_trimmed(self.source, first.span().start..last.span().end)
                    })
                    .unwrap_or_else(|| "pattern".to_string());
                self.loop_counter += 1;
                let loop_id = self.loop_counter;
                let current_depth = self.loop_depth;
                let start_node_count = self.nodes.len();
                let loop_node = self.add_block(
                    format!("Loop #{loop_id}"),
                    format!("L{start_line}–L{end_line}"),
                    BasicBlockKind::Loop,
                    start_line,
                    end_line,
                    body.statements.len(),
                    vec![format!("while {}", truncate_cfg_text(&clauses_str, 32))],
                );
                self.connect_all(incoming, loop_node);

                let body_entry = PendingExit {
                    from_node: loop_node,
                    label: "body".to_string(),
                    condition: Some(truncate_cfg_text(&clauses_str, 28)),
                    conditional: true,
                    is_call: false,
                };
                self.loop_frames.push(CfgLoopFrame {
                    loop_node,
                    break_exits: Vec::new(),
                });
                if !body.statements.is_empty() {
                    self.loop_depth += 1;
                    let body_exits = self.build_stmts(&body.statements, vec![body_entry]);
                    self.loop_depth = self.loop_depth.saturating_sub(1);
                    for mut back in body_exits {
                        back.label = "repeat".to_string();
                        back.conditional = true;
                        back.is_call = true;
                        self.connect_exit(back, loop_node);
                    }
                }
                let break_exits = self
                    .loop_frames
                    .pop()
                    .map(|frame| frame.break_exits)
                    .unwrap_or_default();
                let member_node_ids: Vec<String> = self.nodes[start_node_count..]
                    .iter()
                    .map(|n| n.id.clone())
                    .collect();
                self.groups.push(GraphGroupFrame {
                    id: format!("loop_frame:{loop_id}"),
                    title: format!("while {}", truncate_cfg_text(&clauses_str, 34)),
                    kind: GraphGroupKind::Loop,
                    depth: current_depth,
                    member_node_ids,
                });

                let mut after_loop = vec![PendingExit {
                    from_node: loop_node,
                    label: "exit loop".to_string(),
                    condition: None,
                    conditional: true,
                    is_call: false,
                }];
                after_loop.extend(break_exits);
                incoming = after_loop;
                idx += 1;
                continue;
            }

            // 2. Accumulate a maximal linear Sequence block until the next control-flow split or terminator.
            #[derive(Clone, Copy, PartialEq, Eq)]
            enum SeqTermination {
                None,
                Exit,
                Break,
                Continue,
            }
            let seq_start_idx = idx;
            let mut seq_termination = SeqTermination::None;
            let mut external_links = Vec::new();
            let mut previews: Vec<String> = Vec::new();
            let mut start_line = usize::MAX;
            let mut end_line = 0usize;

            while idx < stmts.len() {
                let s = &stmts[idx];
                if extract_choice_stmt(s).is_some()
                    || matches!(s, Stmt::While { .. } | Stmt::WhileLet { .. })
                    || split_if(s, self.expand_all_ifs).is_some()
                {
                    break;
                }

                let (b_start, b_end) = stmt_byte_span(s);
                start_line = start_line.min(self.lines.line_at(b_start));
                end_line = end_line.max(self.lines.line_at(b_end.saturating_sub(1).max(b_start)));

                if previews.len() < 3
                    && let Some(summary) = summarize_cfg_stmt(self.source, s)
                {
                    previews.push(summary);
                }

                let mut stmt_links = Vec::new();
                let mut conds = Vec::new();
                walk_stmt_links(
                    self.script_path,
                    self.source,
                    s,
                    self.may_return,
                    &mut conds,
                    &mut stmt_links,
                );
                for link in stmt_links {
                    external_links.push((link.target_script, link.is_call, link.condition));
                }

                idx += 1;
                if matches!(s, Stmt::Break { .. }) {
                    seq_termination = SeqTermination::Break;
                    break;
                }
                if matches!(s, Stmt::Continue { .. }) {
                    seq_termination = SeqTermination::Continue;
                    break;
                }
                if !analyze_stmt_outcome(self.script_path, s, self.may_return).can_fallthrough {
                    seq_termination = SeqTermination::Exit;
                    break;
                }
            }

            let stmt_count = idx - seq_start_idx;
            if stmt_count == 0 {
                idx += 1;
                continue;
            }
            if start_line == usize::MAX {
                start_line = 1;
                end_line = 1;
            }

            self.seq_counter += 1;
            let seq_terminated = seq_termination == SeqTermination::Exit;
            let block_kind = if seq_terminated {
                BasicBlockKind::Exit
            } else {
                BasicBlockKind::Sequence
            };
            let title = if seq_terminated {
                format!("Exit Block #{}", self.seq_counter)
            } else {
                format!("Block #{}", self.seq_counter)
            };
            let desc = if start_line == end_line {
                format!("L{start_line} · {stmt_count} stmt(s)")
            } else {
                format!("L{start_line}–L{end_line} · {stmt_count} stmts")
            };
            let seq_node = self.add_block(
                title,
                desc,
                block_kind,
                start_line,
                end_line,
                stmt_count,
                previews,
            );
            self.connect_all(incoming, seq_node);

            for (target_script, is_call, condition) in external_links {
                self.add_external_portal(seq_node, target_script, is_call, condition);
            }

            incoming = match seq_termination {
                SeqTermination::Exit => Vec::new(),
                SeqTermination::Break => {
                    if let Some(frame) = self.loop_frames.last_mut() {
                        frame.break_exits.push(PendingExit {
                            from_node: seq_node,
                            label: "break".to_string(),
                            condition: None,
                            conditional: true,
                            is_call: false,
                        });
                    }
                    Vec::new()
                }
                SeqTermination::Continue => {
                    if let Some(loop_node) = self.loop_frames.last().map(|f| f.loop_node) {
                        self.connect_exit(
                            PendingExit {
                                from_node: seq_node,
                                label: "continue".to_string(),
                                condition: None,
                                conditional: true,
                                is_call: true,
                            },
                            loop_node,
                        );
                    }
                    Vec::new()
                }
                SeqTermination::None => vec![PendingExit {
                    from_node: seq_node,
                    label: "next".to_string(),
                    condition: None,
                    conditional: false,
                    is_call: false,
                }],
            };
        }

        incoming
    }
}

struct ChoiceCfgOption<'a> {
    label: String,
    enable: Option<String>,
    body: &'a [Stmt],
}

struct ChoiceCfgInfo<'a> {
    prompt: String,
    options: Vec<ChoiceCfgOption<'a>>,
}

fn extract_choice_stmt<'a>(stmt: &'a Stmt) -> Option<ChoiceCfgInfo<'a>> {
    let Stmt::Expr(expr) = stmt else {
        return None;
    };
    extract_choice_expr(expr)
}

fn extract_choice_expr(expr: &Expr) -> Option<ChoiceCfgInfo<'_>> {
    let ExprKind::Call {
        callee,
        arguments,
        trailing_block: Some(block),
        ..
    } = &expr.kind
    else {
        return None;
    };
    if expr_callee_name(callee) != "choice" {
        return None;
    }
    let prompt = arguments
        .first()
        .and_then(|a| match &a.value.kind {
            ExprKind::String { value, .. } => Some(value.clone()),
            _ => None,
        })
        .unwrap_or_default();

    let mut options = Vec::new();
    for s in &block.statements {
        if let Some(opt) = extract_choice_option_stmt(s) {
            options.push(opt);
        }
    }
    Some(ChoiceCfgInfo { prompt, options })
}

fn extract_choice_option_stmt<'a>(stmt: &'a Stmt) -> Option<ChoiceCfgOption<'a>> {
    let Stmt::Expr(expr) = stmt else {
        return None;
    };
    let mut cur = expr;
    let mut enable = None;
    let mut outer_block: Option<&'a hiraku_script::ast::Block> = None;
    loop {
        if let ExprKind::Call {
            callee,
            arguments,
            trailing_block,
            ..
        } = &cur.kind
        {
            if outer_block.is_none() {
                outer_block = trailing_block.as_ref();
            }
            if let ExprKind::Member { object, name } = &callee.kind {
                if name.as_str() == "enable"
                    && let Some(arg) = arguments.first()
                {
                    if let ExprKind::Ident(id) = &arg.value.kind {
                        enable = Some(id.clone());
                    } else {
                        enable = Some("cond".to_string());
                    }
                }
                cur = object;
                continue;
            }
            if expr_callee_name(callee) == "option" {
                let label = arguments
                    .first()
                    .and_then(|a| match &a.value.kind {
                        ExprKind::String { value, .. } => Some(value.clone()),
                        _ => None,
                    })
                    .unwrap_or_else(|| "Option".to_string());
                let body: &'a [Stmt] = outer_block
                    .map(|b| b.statements.as_slice())
                    .unwrap_or(&[]);
                return Some(ChoiceCfgOption {
                    label,
                    enable,
                    body,
                });
            }
        }
        return None;
    }
}

/// Returns true when an `if` block is a tiny state/variable-only check (<= 3 statements,
/// no dialogue, choice, loop, goto, call, or return) that should stay folded into its
/// surrounding Sequence block unless `expand_all_ifs` is enabled.
fn is_micro_if(
    then_block: &hiraku_script::ast::Block,
    else_block: Option<&hiraku_script::ast::Block>,
) -> bool {
    let mut count = 0usize;
    if !is_micro_stmts(&then_block.statements, &mut count) {
        return false;
    }
    if let Some(eb) = else_block
        && !is_micro_stmts(&eb.statements, &mut count)
    {
        return false;
    }
    count <= 3
}

fn stmt_value(stmt: &Stmt) -> Option<&Expr> {
    match stmt {
        Stmt::Expr(value)
        | Stmt::Let { value, .. }
        | Stmt::LetDestructure { value, .. }
        | Stmt::Assign { value, .. }
        | Stmt::Global { value: Some(value), .. }
        | Stmt::Return { value: Some(value), .. } => Some(value),
        _ => None,
    }
}

fn split_if(stmt: &Stmt, expand_all: bool) -> Option<&Expr> {
    let expr = stmt_value(stmt)?;
    let ExprKind::If { then_block, else_block, .. } = &expr.kind else {
        return None;
    };
    (expand_all || !is_micro_if(then_block, else_block.as_ref())).then_some(expr)
}

fn is_micro_stmts(stmts: &[Stmt], count: &mut usize) -> bool {
    for s in stmts {
        *count += 1;
        if *count > 3 {
            return false;
        }
        match s {
            Stmt::While { .. }
            | Stmt::WhileLet { .. }
            | Stmt::Return { .. }
            | Stmt::Break { .. }
            | Stmt::Continue { .. }
            | Stmt::Function { .. } => return false,
            _ => {
                if let Some(expr) = stmt_value(s) {
                    if let ExprKind::If { then_block, else_block, .. }
                    | ExprKind::IfLet { then_block, else_block, .. } = &expr.kind
                    {
                        if !is_micro_stmts(&then_block.statements, count)
                            || else_block.as_ref().is_some_and(|eb| !is_micro_stmts(&eb.statements, count))
                        {
                            return false;
                        }
                    } else if expr_is_narrative_or_nav(expr) {
                        return false;
                    }
                }
            }
        }
    }
    true
}

fn expr_is_narrative_or_nav(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::String { .. } => true,
        ExprKind::Binary {
            op: BinaryOp::Colon,
            ..
        } => true,
        ExprKind::Call {
            callee,
            trailing_block,
            ..
        } => {
            let name = expr_callee_name(callee);
            if matches!(
                name.as_str(),
                "story.goto" | "story.call" | "choice" | "option" | "ui.open"
            ) {
                return true;
            }
            if let Some(blk) = trailing_block {
                let mut dummy = 0;
                if !is_micro_stmts(&blk.statements, &mut dummy) {
                    return true;
                }
            }
            if let ExprKind::Member { object, .. } = &callee.kind {
                return expr_is_narrative_or_nav(object);
            }
            false
        }
        _ => false,
    }
}

fn stmt_byte_span(stmt: &Stmt) -> (usize, usize) {
    let span = hiraku_script::cst::statement_span(stmt);
    (span.start, span.end)
}

fn try_summarize_async_expr(expr: &Expr) -> Option<String> {
    let target = match &expr.kind {
        ExprKind::Call {
            callee, arguments, ..
        } if arguments.is_empty() => {
            if let ExprKind::Member { object, name } = &callee.kind
                && name == "await"
            {
                object.as_ref()
            } else {
                expr
            }
        }
        _ => expr,
    };
    if let ExprKind::Call {
        callee,
        arguments,
        trailing_block: Some(blk),
        ..
    } = &target.kind
        && arguments.is_empty()
    {
        let cname = expr_callee_name(callee);
        if cname == "par" {
            return Some(format!("\u{2551} Parallel ({})", blk.statements.len()));
        } else if cname == "seq" {
            return Some(format!("\u{2502} Sequence ({})", blk.statements.len()));
        }
    }
    None
}

fn summarize_cfg_stmt(source: &str, stmt: &Stmt) -> Option<String> {
    match stmt {
        Stmt::Expr(expr) => {
            if let Some(async_badge) = try_summarize_async_expr(expr) {
                return Some(async_badge);
            }
            match &expr.kind {
                ExprKind::If { condition, .. } => {
                    let c = slice_trimmed(source, condition.span.range());
                    Some(format!("if {}", truncate_cfg_text(&c, 30)))
                }
                ExprKind::Binary {
                    left,
                    op: BinaryOp::Colon,
                    right,
                } => {
                    let spk = match &left.kind {
                        ExprKind::String { value, .. } => value.trim().to_string(),
                        _ => slice_trimmed(source, left.span.start..left.span.end),
                    };
                    let txt = match &right.kind {
                        ExprKind::String { value, .. } => value.clone(),
                        _ => slice_trimmed(source, right.span.start..right.span.end),
                    };
                    if spk.is_empty() {
                        Some(format!("\"{}\"", truncate_cfg_text(&txt, 30)))
                    } else {
                        Some(format!("{spk}: {}", truncate_cfg_text(&txt, 24)))
                    }
                }
                ExprKind::String { value, .. } => {
                    Some(format!("\"{}\"", truncate_cfg_text(value, 32)))
                }
                _ => {
                    let raw = slice_trimmed(source, expr.span.start..expr.span.end);
                    let first = raw.lines().next().unwrap_or("").trim();
                    (!first.is_empty()).then(|| truncate_cfg_text(first, 34))
                }
            }
        }
        Stmt::Let { name, value, .. } => {
            if let Some(async_badge) = try_summarize_async_expr(value) {
                Some(format!("{async_badge} -> {name}"))
            } else {
                Some(format!("let {name} = ..."))
            }
        }
        Stmt::Assign { target, .. } => {
            let t = slice_trimmed(source, target.span.start..target.span.end);
            Some(format!("{} = ...", truncate_cfg_text(&t, 26)))
        }
        Stmt::Return { .. } => Some("return".to_string()),
        Stmt::Break { .. } => Some("break".to_string()),
        Stmt::Continue { .. } => Some("continue".to_string()),
        _ => None,
    }
}

fn slice_trimmed(source: &str, span: std::ops::Range<usize>) -> String {
    source
        .get(span)
        .unwrap_or("")
        .trim()
        .to_string()
}

fn truncate_cfg_text(s: &str, max_chars: usize) -> String {
    let single = s.lines().next().unwrap_or("").trim();
    let mut chars = single.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{prefix}...")
    } else {
        prefix
    }
}

/// Computes a layered DAG layout for the story graph.
pub fn compute_auto_layout(graph: &mut StoryGraph, startup_script: &str) {
    super::layout_engine::compute_layered_layout(graph, startup_script);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BlockOutcome {
    can_fallthrough: bool,
    can_return: bool,
    can_break: bool,
}

impl BlockOutcome {
    const NORMAL: Self = Self {
        can_fallthrough: true,
        can_return: false,
        can_break: false,
    };
    const DIVERGE: Self = Self {
        can_fallthrough: false,
        can_return: false,
        can_break: false,
    };
    const RETURN: Self = Self {
        can_fallthrough: false,
        can_return: true,
        can_break: false,
    };
    const BREAK: Self = Self {
        can_fallthrough: false,
        can_return: false,
        can_break: true,
    };

    // An exit from an operand bypasses the rest of the expression.
    fn then(self, next: Self) -> Self {
        if self.can_fallthrough {
            Self { can_fallthrough: false, ..self }.union(next)
        } else {
            self
        }
    }

    fn union(self, other: Self) -> Self {
        Self {
            can_fallthrough: self.can_fallthrough || other.can_fallthrough,
            can_return: self.can_return || other.can_return,
            can_break: self.can_break || other.can_break,
        }
    }
}

/// Computes interprocedural `may_return[script]` across all story scripts using a
/// greatest-fixed-point pass.
///
/// In Hiraku's runtime (`command_runtime.rs`), `story.goto(...)` replaces the entire
/// `StoryRuntime` and its call stack — it NEVER returns to any caller on the call stack.
/// Therefore a script has `may_return == false` iff EVERY static control-flow path through
/// that script diverges via `story.goto(...)` (or via calling another non-returning script).
pub fn compute_script_may_return_cached(
    cache: &BTreeMap<String, CachedScriptAnalysis>,
) -> BTreeMap<String, bool> {
    let mut may_return: BTreeMap<String, bool> = BTreeMap::new();
    let mut parsed_nav_scripts: Vec<(&str, &Program)> = Vec::new();

    for (path, entry) in cache {
        if !entry.is_story_script {
            continue;
        }
        may_return.insert(path.clone(), true);
        if let Some(program) = entry.program.as_deref() {
            parsed_nav_scripts.push((path.as_str(), program));
        }
    }

    for _ in 0..16 {
        let mut changed = false;
        for (path, program) in &parsed_nav_scripts {
            let outcome = analyze_stmts_outcome(path, &program.statements, &may_return);
            let next_val = outcome.can_fallthrough || outcome.can_return;
            if may_return.get(*path).copied() != Some(next_val) {
                may_return.insert((*path).to_string(), next_val);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    may_return
}

fn analyze_stmts_outcome(
    script_path: &str,
    stmts: &[Stmt],
    may_return: &BTreeMap<String, bool>,
) -> BlockOutcome {
    let mut can_return = false;
    let mut can_break = false;
    for stmt in stmts {
        let out = analyze_stmt_outcome(script_path, stmt, may_return);
        can_return |= out.can_return;
        can_break |= out.can_break;
        if !out.can_fallthrough {
            return BlockOutcome {
                can_fallthrough: false,
                can_return,
                can_break,
            };
        }
    }
    BlockOutcome {
        can_fallthrough: true,
        can_return,
        can_break,
    }
}

fn analyze_stmt_outcome(
    script_path: &str,
    stmt: &Stmt,
    may_return: &BTreeMap<String, bool>,
) -> BlockOutcome {
    let value = stmt_value(stmt)
        .map(|expr| analyze_expr_outcome(script_path, expr, may_return))
        .unwrap_or(BlockOutcome::NORMAL);
    match stmt {
        Stmt::Return { .. } => value.then(BlockOutcome::RETURN),
        Stmt::Break { .. } => BlockOutcome::BREAK,
        Stmt::Continue { .. } => BlockOutcome::DIVERGE,
        Stmt::While {
            condition, body, ..
        } => {
            let body_out = analyze_stmts_outcome(script_path, &body.statements, may_return);
            let can_fallthrough =
                !matches!(condition.kind, ExprKind::Bool(true)) || body_out.can_break;
            analyze_expr_outcome(script_path, condition, may_return).then(BlockOutcome {
                can_fallthrough,
                can_return: body_out.can_return,
                can_break: false,
            })
        }
        Stmt::WhileLet { clauses, body, .. } => {
            let mut cond_out = BlockOutcome::NORMAL;
            for clause in clauses {
                let expr = match clause {
                    hiraku_script::IfLetClause::Let { value, .. }
                    | hiraku_script::IfLetClause::Condition(value) => value,
                };
                cond_out = cond_out.then(analyze_expr_outcome(script_path, expr, may_return));
            }
            let body_out = analyze_stmts_outcome(script_path, &body.statements, may_return);
            cond_out.then(BlockOutcome {
                can_fallthrough: true,
                can_return: body_out.can_return,
                can_break: false,
            })
        }
        Stmt::Assign { target, .. } => analyze_expr_outcome(script_path, target, may_return).then(value),
        _ => value,
    }
}

// Enumerate static alternatives without evaluating the condition. An empty
// condition denotes the final else arm. Preserve outer labels for nested ifs.
fn visit_navigation_targets<'a>(
    target: &'a Expr,
    path: &mut Vec<Option<&'a Expr>>,
    visit: &mut impl FnMut(&Expr, &[Option<&Expr>]),
) {
    if let ExprKind::If { condition, then_block, else_block, .. } = &target.kind {
        if let Some(yes) = then_block.tail_expression() {
            path.push(Some(condition));
            visit_navigation_targets(yes, path, visit);
            path.pop();
        }
        if let Some(no) = else_block.as_ref().and_then(|block| block.tail_expression()) {
            if matches!(no.kind, ExprKind::If { .. }) {
                visit_navigation_targets(no, path, visit);
            } else {
                path.push(None);
                visit(no, path);
                path.pop();
            }
        }
    } else {
        visit(target, path);
    }
}

fn analyze_expr_outcome(
    script_path: &str,
    expr: &Expr,
    may_return: &BTreeMap<String, bool>,
) -> BlockOutcome {
    if let Some(choice) = extract_choice_expr(expr) {
        if choice.options.is_empty() {
            return BlockOutcome::NORMAL;
        }
        let mut combined = BlockOutcome::DIVERGE;
        for opt in &choice.options {
            let opt_out = analyze_stmts_outcome(script_path, opt.body, may_return);
            combined = combined.union(opt_out);
        }
        return combined;
    }

    let outcome = |expr: &Expr| analyze_expr_outcome(script_path, expr, may_return);
    match &expr.kind {
        ExprKind::If { condition, then_block, else_block } => {
            let truthy = analyze_stmts_outcome(script_path, &then_block.statements, may_return);
            let falsy = else_block.as_ref().map_or(BlockOutcome::NORMAL, |block| {
                analyze_stmts_outcome(script_path, &block.statements, may_return)
            });
            outcome(condition).then(truthy.union(falsy))
        }
        ExprKind::IfLet { clauses, then_block, else_block } => {
            let mut cond_out = BlockOutcome::NORMAL;
            for clause in clauses {
                let expr = match clause {
                    hiraku_script::IfLetClause::Let { value, .. }
                    | hiraku_script::IfLetClause::Condition(value) => value,
                };
                cond_out = cond_out.then(outcome(expr));
            }
            let truthy = analyze_stmts_outcome(script_path, &then_block.statements, may_return);
            let falsy = else_block.as_ref().map_or(BlockOutcome::NORMAL, |block| {
                analyze_stmts_outcome(script_path, &block.statements, may_return)
            });
            cond_out.then(truthy.union(falsy))
        }
        ExprKind::When { value, arms } => {
            let alternatives = arms.iter().map(|arm| {
                let body = analyze_stmts_outcome(script_path, &arm.body.statements, may_return);
                if let Some(guard) = &arm.guard {
                    outcome(guard).then(body)
                } else {
                    body
                }
            }).reduce(BlockOutcome::union).unwrap_or(BlockOutcome::NORMAL);
            outcome(value).then(alternatives)
        }
        ExprKind::Binary { left, op: BinaryOp::And | BinaryOp::Or, right }
        | ExprKind::Elvis { value: left, fallback: right } => {
            outcome(left).then(outcome(right).union(BlockOutcome::NORMAL))
        }
        ExprKind::Block(blk) => analyze_stmts_outcome(script_path, &blk.statements, may_return),
        _ => {
            let mut evaluated = BlockOutcome::NORMAL;
            expr.visit_operands(|part| {
                if evaluated.can_fallthrough {
                    evaluated = evaluated.then(outcome(part));
                }
            });
            let ExprKind::Call { callee, arguments, .. } = &expr.kind else {
                return evaluated;
            };
            let name = expr_callee_name(callee);
            if matches!(name.as_str(), "story.goto" | "story.call")
                && let Some(first) = arguments.first()
            {
                let mut diverges = true;
                visit_navigation_targets(&first.value, &mut Vec::new(), &mut |arg, _| {
                    let Some(value) = extract_nav_target(arg) else {
                        diverges &= name == "story.goto";
                        return;
                    };
                    if value.trim().is_empty() {
                        diverges = false;
                    } else if name == "story.call" {
                        let target = resolve_relative_script(script_path, &value);
                        let target_returns = may_return.get(&target).copied().or_else(|| {
                            let module = hiraku_script::project::canonical_module_name(&target).ok()?;
                            may_return.iter().find_map(|(k, &v)| {
                                (hiraku_script::project::canonical_module_name(k).ok().as_deref()
                                    == Some(module.as_str()))
                                .then_some(v)
                            })
                        });
                        diverges &= target_returns == Some(false);
                    }
                });
                if diverges {
                    return evaluated.then(BlockOutcome::DIVERGE);
                }
            }
            evaluated
        }
    }
}

/// Scans all story scripts for unreachable statements that follow a diverging `story.goto(...)`
/// or a non-returning `story.call(...)` (whose callee always terminates via `story.goto`).
pub fn find_unreachable_after_navigation(
    documents: &BTreeMap<String, String>,
    may_return: &BTreeMap<String, bool>,
) -> Vec<UnreachableCodeWarning> {
    let mut warnings = Vec::new();
    for (path, src) in documents {
        if !path.ends_with(".hks") || is_ui_script_source(src) || is_library_module(src) {
            continue;
        }
        if !src.contains("story.goto") && !src.contains("story.call") {
            continue;
        }
        let Ok(program) = hiraku_script::parse_program(src) else {
            continue;
        };
        let lines = CfgLineIndex::new(src);
        collect_unreachable_in_stmts(path, &lines, &program.statements, may_return, &mut warnings);
    }
    warnings
}

fn collect_unreachable_in_stmts(
    script_path: &str,
    lines: &CfgLineIndex,
    stmts: &[Stmt],
    may_return: &BTreeMap<String, bool>,
    warnings: &mut Vec<UnreachableCodeWarning>,
) {
    for (i, stmt) in stmts.iter().enumerate() {
        // Recurse into nested control-flow bodies first.
        stmt.visit_blocks(|block, _| {
            collect_unreachable_in_stmts(script_path, lines, &block.statements, may_return, warnings);
        });

        let outcome = analyze_stmt_outcome(script_path, stmt, may_return);
        if !outcome.can_fallthrough && i + 1 < stmts.len() {
            let (next_start, _) = stmt_byte_span(&stmts[i + 1]);
            let line = lines.line_at(next_start);
            let reason = describe_diverging_stmt(script_path, stmt);
            warnings.push(UnreachableCodeWarning {
                path: script_path.to_string(),
                line,
                message: format!("Unreachable statement after {reason}"),
            });
            break;
        }
    }
}

fn describe_diverging_stmt(script_path: &str, stmt: &Stmt) -> String {
    match stmt {
        Stmt::Return { .. } => "`return`".to_string(),
        Stmt::Break { .. } => "`break`".to_string(),
        Stmt::Continue { .. } => "`continue`".to_string(),
        Stmt::While { .. } => "infinite `while true` loop".to_string(),
        _ if split_if(stmt, true).is_some() => "`if / else` where all branches diverge".to_string(),
        Stmt::Expr(expr) => {
            if extract_choice_stmt(stmt).is_some() {
                return "`choice` where all options diverge".to_string();
            }
            if let ExprKind::Call {
                callee, arguments, ..
            } = &expr.kind
            {
                let name = expr_callee_name(callee);
                if name == "story.goto" {
                    return "unconditional `story.goto`".to_string();
                }
                if name == "story.call"
                    && let Some(first) = arguments.first()
                    && let Some(value) = extract_nav_target(&first.value)
                    && !value.trim().is_empty()
                {
                    let resolved = resolve_relative_script(script_path, &value);
                    return format!(
                        "non-returning `story.call({value})` (`{resolved}` always terminates via `story.goto`)"
                    );
                }
            }
            "diverging statement".to_string()
        }
        _ => "diverging statement".to_string(),
    }
}

/// Orders a folder's scripts approximately by CFG execution order using:
/// 1. Root prioritization (externally entered targets -> `entry.hks` -> 0 in-folder indegree -> alphabetical)
/// 2. DFS cycle breaking (removes back-edges so cyclic/retry scripts never deadlock)
/// 3. Discovery-rank Kahn's topological sort (keeps diamond merges after all branches and preserves
///    exact sequential `story.call` / `story.goto` source order).
fn order_folder_scripts_by_cfg(
    mut scripts: Vec<String>,
    raw_links_by_script: &BTreeMap<String, Vec<ExtractedLink>>,
    externally_entered: &BTreeSet<String>,
    startup_script: &str,
) -> Vec<String> {
    scripts.sort();
    let n = scripts.len();
    if n <= 1 {
        return scripts;
    }

    let path_to_idx: BTreeMap<&str, usize> = scripts
        .iter()
        .enumerate()
        .map(|(i, p)| (p.as_str(), i))
        .collect();

    // Build folder-internal adjacency list preserving AST transition order.
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut indeg: Vec<usize> = vec![0; n];
    for (u, path) in scripts.iter().enumerate() {
        if let Some(links) = raw_links_by_script.get(path) {
            for link in links {
                if let Some(&v) = path_to_idx.get(link.target_script.as_str())
                    && v != u
                    && !adj[u].contains(&v)
                {
                    adj[u].push(v);
                    indeg[v] += 1;
                }
            }
        }
    }

    // Prioritize natural folder roots: startup -> externally entered -> `entry.*` -> zero in-folder indegree.
    let mut root_candidates: Vec<usize> = (0..n).collect();
    root_candidates.sort_by_key(|&i| {
        let p = scripts[i].as_str();
        let is_startup = p == startup_script;
        let is_ext = externally_entered.contains(p);
        let is_entry = Path::new(p)
            .file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|stem| stem.eq_ignore_ascii_case("entry"));
        let zero_indeg = indeg[i] == 0;
        let tier = if is_startup {
            0u8
        } else if is_ext && is_entry {
            1
        } else if is_ext {
            2
        } else if is_entry {
            3
        } else if zero_indeg {
            4
        } else {
            5
        };
        (tier, i)
    });

    // DFS from prioritized roots to break cycles (ignoring back-edges) and assign discovery ranks.
    let mut state = vec![0u8; n]; // 0 = unvisited, 1 = on stack, 2 = finished
    let mut dag_adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut dag_indeg = vec![0usize; n];
    let mut discovery_rank = vec![usize::MAX; n];
    let mut next_rank = 0usize;

    fn dfs_dag(
        u: usize,
        adj: &[Vec<usize>],
        state: &mut [u8],
        dag_adj: &mut [Vec<usize>],
        dag_indeg: &mut [usize],
        discovery_rank: &mut [usize],
        next_rank: &mut usize,
    ) {
        state[u] = 1;
        if discovery_rank[u] == usize::MAX {
            discovery_rank[u] = *next_rank;
            *next_rank += 1;
        }
        for &v in &adj[u] {
            match state[v] {
                0 => {
                    dag_adj[u].push(v);
                    dag_indeg[v] += 1;
                    dfs_dag(v, adj, state, dag_adj, dag_indeg, discovery_rank, next_rank);
                }
                2 => {
                    // Forward or cross edge in the DAG (safe, no cycle).
                    dag_adj[u].push(v);
                    dag_indeg[v] += 1;
                }
                _ => {
                    // Back-edge closing a cycle: omit from DAG so topological sort succeeds.
                }
            }
        }
        state[u] = 2;
    }

    for &r in &root_candidates {
        if state[r] == 0 {
            dfs_dag(
                r,
                &adj,
                &mut state,
                &mut dag_adj,
                &mut dag_indeg,
                &mut discovery_rank,
                &mut next_rank,
            );
        }
    }

    // Kahn's topological sort breaking ties by `(discovery_rank, alphabetical_idx)` so
    // sequential calls & branches stay in narrative order while merge nodes wait for all branches.
    let mut ready: BTreeSet<(usize, usize)> = BTreeSet::new();
    for i in 0..n {
        if dag_indeg[i] == 0 {
            ready.insert((discovery_rank[i], i));
        }
    }

    let mut ordered_indices = Vec::with_capacity(n);
    while let Some((_, u)) = ready.pop_first() {
        ordered_indices.push(u);
        for &v in &dag_adj[u] {
            dag_indeg[v] = dag_indeg[v].saturating_sub(1);
            if dag_indeg[v] == 0 {
                ready.insert((discovery_rank[v], v));
            }
        }
    }

    // Safety fallback if any node somehow remained unemitted.
    if ordered_indices.len() < n {
        let emitted: BTreeSet<usize> = ordered_indices.iter().copied().collect();
        for i in 0..n {
            if !emitted.contains(&i) {
                ordered_indices.push(i);
            }
        }
    }

    ordered_indices
        .into_iter()
        .map(|i| scripts[i].clone())
        .collect()
}

fn extract_script_links_cached(
    script_path: &str,
    source: &str,
    entry: &CachedScriptAnalysis,
    may_return: &BTreeMap<String, bool>,
) -> Vec<ExtractedLink> {
    if !entry.has_links {
        return Vec::new();
    }
    let Some(program) = entry.program.as_deref() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut conditions = Vec::new();
    walk_stmts_links(
        script_path,
        source,
        &program.statements,
        may_return,
        &mut conditions,
        &mut out,
    );
    out
}

fn walk_stmts_links(
    script_path: &str,
    source: &str,
    stmts: &[Stmt],
    may_return: &BTreeMap<String, bool>,
    conditions: &mut Vec<String>,
    out: &mut Vec<ExtractedLink>,
) {
    for stmt in stmts {
        walk_stmt_links(script_path, source, stmt, may_return, conditions, out);
        // Stop walking unreachable statements after an unconditional `story.goto` or a
        // non-returning `story.call` so dead `story.goto` lines never create false graph wires.
        if !analyze_stmt_outcome(script_path, stmt, may_return).can_fallthrough {
            break;
        }
    }
}

fn walk_stmt_links(
    script_path: &str,
    source: &str,
    stmt: &Stmt,
    may_return: &BTreeMap<String, bool>,
    conditions: &mut Vec<String>,
    out: &mut Vec<ExtractedLink>,
) {
    match stmt {
        Stmt::While {
            condition, body, ..
        } => {
            walk_expr_links(script_path, source, condition, may_return, conditions, out);
            let conditional_loop = !matches!(condition.kind, ExprKind::Bool(true));
            if conditional_loop {
                let cond_text = source
                    .get(condition.span.start..condition.span.end)
                    .unwrap_or("condition")
                    .trim();
                conditions.push(format!("while {cond_text}"));
            }
            walk_stmts_links(
                script_path,
                source,
                &body.statements,
                may_return,
                conditions,
                out,
            );
            if conditional_loop {
                conditions.pop();
            }
        }
        Stmt::WhileLet { clauses, body, .. } => {
            for clause in clauses {
                let expr = match clause {
                    hiraku_script::IfLetClause::Let { value, .. }
                    | hiraku_script::IfLetClause::Condition(value) => value,
                };
                walk_expr_links(script_path, source, expr, may_return, conditions, out);
            }
            let clauses_text = clauses
                .first()
                .zip(clauses.last())
                .and_then(|(first, last)| source.get(first.span().start..last.span().end))
                .unwrap_or("pattern")
                .trim();
            conditions.push(format!("while {clauses_text}"));
            walk_stmts_links(
                script_path,
                source,
                &body.statements,
                may_return,
                conditions,
                out,
            );
            conditions.pop();
        }
        Stmt::Function { body, .. } => {
            walk_stmts_links(
                script_path,
                source,
                &body.statements,
                may_return,
                conditions,
                out,
            );
        }
        _ => {
            if let Stmt::Assign { target, .. } = stmt {
                walk_expr_links(script_path, source, target, may_return, conditions, out);
            }
            if let Some(value) = stmt_value(stmt) {
                walk_expr_links(script_path, source, value, may_return, conditions, out);
            }
        }
    }
}

fn walk_expr_links(
    script_path: &str,
    source: &str,
    expr: &Expr,
    may_return: &BTreeMap<String, bool>,
    conditions: &mut Vec<String>,
    out: &mut Vec<ExtractedLink>,
) {
    match &expr.kind {
        ExprKind::Call {
            callee,
            arguments,
            trailing_block,
            ..
        } => {
            let name = expr_callee_name(callee);
            if name == "story.goto" || name == "story.call" {
                if let Some(first) = arguments.first() {
                    visit_navigation_targets(&first.value, &mut Vec::new(), &mut |arg, path| {
                        let Some(value) = extract_nav_target(arg) else { return };
                        let resolved = if value.trim().is_empty() {
                            String::new()
                        } else {
                            resolve_relative_script(script_path, &value)
                        };
                        let mut labels = conditions.clone();
                        labels.extend(path.iter().map(|condition| match condition {
                            Some(test) => format!("if {}", slice_trimmed(source, test.span.range())),
                            None => "else".to_string(),
                        }));
                        let start = expr.span.start.min(source.len());
                        let source_line = source[..start].bytes().filter(|&b| b == b'\n').count() + 1;
                        out.push(ExtractedLink {
                            target_script: resolved,
                            condition: (!labels.is_empty()).then(|| labels.join(" & ")),
                            via_calls: Vec::new(),
                            is_call: name == "story.call",
                            source_line,
                        });
                    });
                }
            } else if name == "option" {
                let label = arguments
                    .first()
                    .and_then(|a| match &a.value.kind {
                        ExprKind::String { value, .. } => Some(value.clone()),
                        _ => None,
                    })
                    .unwrap_or_else(|| "...".to_string());
                conditions.push(format!("if choice {label}"));
                let mut opt_links = Vec::new();
                if let Some(block) = trailing_block {
                    walk_stmts_links(
                        script_path,
                        source,
                        &block.statements,
                        may_return,
                        conditions,
                        &mut opt_links,
                    );
                }
                conditions.pop();

                // Aggregate per-option links so a single `option` with multiple `story.call` + `story.goto`
                // collapses cleanly into 1 primary exit port instead of exploding into many parallel wires.
                let mut real_gotos = Vec::new();
                let mut calls = Vec::new();
                let mut self_gotos = Vec::new();
                for link in opt_links {
                    if link.is_call {
                        if link.target_script != script_path {
                            calls.push(link);
                        }
                    } else if link.target_script != script_path {
                        real_gotos.push(link);
                    } else {
                        self_gotos.push(link);
                    }
                }

                if !real_gotos.is_empty() {
                    let mut folded_calls = Vec::new();
                    for c in &calls {
                        let lbl = compact_target_label(&c.target_script);
                        if !folded_calls.contains(&lbl) {
                            folded_calls.push(lbl);
                        }
                        for extra in &c.via_calls {
                            if !folded_calls.contains(extra) {
                                folded_calls.push(extra.clone());
                            }
                        }
                    }
                    for mut g in real_gotos {
                        for lbl in &folded_calls {
                            if !g.via_calls.contains(lbl) {
                                g.via_calls.push(lbl.clone());
                            }
                        }
                        out.push(g);
                    }
                } else if !calls.is_empty() {
                    let mut primary = calls.remove(0);
                    for extra_call in calls {
                        let lbl = compact_target_label(&extra_call.target_script);
                        if lbl != compact_target_label(&primary.target_script)
                            && !primary.via_calls.contains(&lbl)
                        {
                            primary.via_calls.push(lbl);
                        }
                        for nested in extra_call.via_calls {
                            if !primary.via_calls.contains(&nested) {
                                primary.via_calls.push(nested);
                            }
                        }
                    }
                    out.push(primary);
                } else {
                    out.extend(self_gotos);
                }
                return;
            } else if let ExprKind::Member { object, name: method } = &callee.kind
                && method == "onExpire"
            {
                if let Some(first) = arguments.first() {
                    let nav_target = extract_nav_target(&first.value).or_else(|| {
                        if let ExprKind::String { value, .. } = &first.value.kind {
                            Some(value.clone())
                        } else {
                            None
                        }
                    });
                    if let Some(value) = nav_target {
                        let resolved = if value.trim().is_empty() {
                            String::new()
                        } else {
                            resolve_relative_script(script_path, &value)
                        };
                        let condition = if conditions.is_empty() {
                            Some("on expire".to_string())
                        } else {
                            Some(format!("{} & on expire", conditions.join(" & ")))
                        };
                        let start = expr.span.start.min(source.len());
                        let source_line =
                            source[..start].bytes().filter(|&b| b == b'\n').count() + 1;
                        out.push(ExtractedLink {
                            target_script: resolved,
                            condition,
                            via_calls: Vec::new(),
                            is_call: false,
                            source_line,
                        });
                    }
                }
                walk_expr_links(script_path, source, object, may_return, conditions, out);
                for arg in arguments {
                    walk_expr_links(script_path, source, &arg.value, may_return, conditions, out);
                }
                return;
            } else if let ExprKind::Member { object, name: method } = &callee.kind
                && method == "enable"
                && matches!(object.kind, ExprKind::Call { .. })
            {
                let cond_text = arguments
                    .first()
                    .and_then(|a| source.get(a.value.span.start..a.value.span.end))
                    .map(str::trim)
                    .unwrap_or("");
                if !cond_text.is_empty() {
                    conditions.push(format!("if {cond_text}"));
                }
                walk_expr_links(script_path, source, object, may_return, conditions, out);
                if !cond_text.is_empty() {
                    conditions.pop();
                }
                return;
            }

            walk_expr_links(script_path, source, callee, may_return, conditions, out);
            for arg in arguments {
                walk_expr_links(script_path, source, &arg.value, may_return, conditions, out);
            }
            if let Some(block) = trailing_block {
                walk_stmts_links(
                    script_path,
                    source,
                    &block.statements,
                    may_return,
                    conditions,
                    out,
                );
            }
        }
        ExprKind::Block(block) => {
            walk_stmts_links(
                script_path,
                source,
                &block.statements,
                may_return,
                conditions,
                out,
            );
        }
        ExprKind::If {
            condition,
            then_block,
            else_block,
        } => {
            walk_expr_links(script_path, source, condition, may_return, conditions, out);
            if !analyze_expr_outcome(script_path, condition, may_return).can_fallthrough {
                return;
            }
            let cond_text = source
                .get(condition.span.start..condition.span.end)
                .unwrap_or("condition")
                .trim();
            conditions.push(format!("if {cond_text}"));
            walk_stmts_links(
                script_path,
                source,
                &then_block.statements,
                may_return,
                conditions,
                out,
            );
            conditions.pop();
            if let Some(eb) = else_block {
                // Flatten `else { if ... }` chains so labels read `if cond` instead of `else & if cond`.
                if matches!(
                    eb.statements.as_slice(),
                    [Stmt::Expr(Expr {
                        kind: ExprKind::If { .. } | ExprKind::IfLet { .. },
                        ..
                    })]
                ) {
                    walk_stmt_links(
                        script_path,
                        source,
                        &eb.statements[0],
                        may_return,
                        conditions,
                        out,
                    );
                } else {
                    conditions.push("else".to_string());
                    walk_stmts_links(
                        script_path,
                        source,
                        &eb.statements,
                        may_return,
                        conditions,
                        out,
                    );
                    conditions.pop();
                }
            }
        }
        ExprKind::IfLet {
            clauses,
            then_block,
            else_block,
        } => {
            for clause in clauses {
                let expr = match clause {
                    hiraku_script::IfLetClause::Let { value, .. }
                    | hiraku_script::IfLetClause::Condition(value) => value,
                };
                walk_expr_links(script_path, source, expr, may_return, conditions, out);
                if !analyze_expr_outcome(script_path, expr, may_return).can_fallthrough {
                    return;
                }
            }
            let clauses_text = clauses
                .first()
                .zip(clauses.last())
                .and_then(|(first, last)| source.get(first.span().start..last.span().end))
                .unwrap_or("pattern")
                .trim();
            conditions.push(format!("if {clauses_text}"));
            walk_stmts_links(
                script_path,
                source,
                &then_block.statements,
                may_return,
                conditions,
                out,
            );
            conditions.pop();
            if let Some(eb) = else_block {
                if matches!(
                    eb.statements.as_slice(),
                    [Stmt::Expr(Expr {
                        kind: ExprKind::If { .. } | ExprKind::IfLet { .. },
                        ..
                    })]
                ) {
                    walk_stmt_links(
                        script_path,
                        source,
                        &eb.statements[0],
                        may_return,
                        conditions,
                        out,
                    );
                } else {
                    conditions.push("else".to_string());
                    walk_stmts_links(
                        script_path,
                        source,
                        &eb.statements,
                        may_return,
                        conditions,
                        out,
                    );
                    conditions.pop();
                }
            }
        }
        ExprKind::When { value, arms } => {
            walk_expr_links(script_path, source, value, may_return, conditions, out);
            for arm in arms {
                if let Some(guard) = &arm.guard {
                    walk_expr_links(script_path, source, guard, may_return, conditions, out);
                }
                let arm_label = match &arm.pattern {
                    hiraku_script::WhenPattern::Variant { name, .. } => format!(".{name}"),
                    hiraku_script::WhenPattern::Tuple { .. } => "(...)".to_string(),
                    hiraku_script::WhenPattern::Is { ty } => {
                        format!("is {}", slice_trimmed(source, ty.span.range()))
                    }
                    hiraku_script::WhenPattern::Null => "null".to_string(),
                    hiraku_script::WhenPattern::Else => "else".to_string(),
                };
                conditions.push(format!("when {arm_label}"));
                walk_stmts_links(
                    script_path,
                    source,
                    &arm.body.statements,
                    may_return,
                    conditions,
                    out,
                );
                conditions.pop();
            }
        }
        ExprKind::Binary { left, right, .. } => {
            walk_expr_links(script_path, source, left, may_return, conditions, out);
            walk_expr_links(script_path, source, right, may_return, conditions, out);
        }
        ExprKind::Lambda { body, .. } => {
            walk_stmts_links(
                script_path,
                source,
                &body.statements,
                may_return,
                conditions,
                out,
            );
        }
        _ => expr.visit_operands(|value| {
            walk_expr_links(script_path, source, value, may_return, conditions, out);
        }),
    }
}

fn expr_callee_name(expr: &Expr) -> String {
    match &expr.kind {
        ExprKind::Ident(name) => name.clone(),
        ExprKind::Member { object, name } => {
            let prefix = expr_callee_name(object);
            if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}.{name}")
            }
        }
        _ => String::new(),
    }
}

/// Returns true if two project-relative script paths identify the same module
/// (either exact path match or identical normalized canonical module name, so
/// `scripts/b101_end.hks` matches `scripts/b101-end.hks`).
pub fn script_paths_match(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    match (
        hiraku_script::project::canonical_module_name(a),
        hiraku_script::project::canonical_module_name(b),
    ) {
        (Ok(ma), Ok(mb)) => ma == mb,
        _ => false,
    }
}

fn canonicalize_link_targets(
    links: &mut [ExtractedLink],
    module_to_path: &BTreeMap<String, String>,
) {
    for link in links {
        if !link.target_script.is_empty()
            && let Ok(mod_name) = hiraku_script::project::canonical_module_name(&link.target_script)
            && let Some(actual) = module_to_path.get(&mod_name)
        {
            link.target_script = actual.clone();
        }
    }
}

pub fn resolve_relative_script(from_script: &str, target: &str) -> String {
    let trimmed = target.trim();
    if let Some(at_body) = trimmed.strip_prefix('@') {
        let segs: Vec<&str> = at_body.split('.').filter(|s| !s.is_empty()).collect();
        if segs.is_empty() {
            return String::new();
        }
        let from_dir: Vec<&str> = Path::new(from_script)
            .parent()
            .map(|p| {
                p.components()
                    .filter_map(|c| c.as_os_str().to_str())
                    .filter(|s| !s.is_empty() && *s != ".")
                    .collect()
            })
            .unwrap_or_default();
        let mut parts: Vec<String> = match segs[0] {
            "root" => segs[1..].iter().map(|s| (*s).to_string()).collect(),
            "super" => {
                let mut p: Vec<String> = from_dir
                    .iter()
                    .take(from_dir.len().saturating_sub(1))
                    .map(|s| (*s).to_string())
                    .collect();
                p.extend(segs[1..].iter().map(|s| (*s).to_string()));
                p
            }
            _ => {
                let mut p: Vec<String> = from_dir.iter().map(|s| (*s).to_string()).collect();
                p.extend(segs.iter().map(|s| (*s).to_string()));
                p
            }
        };
        if let Some(last) = parts.last_mut()
            && !last.ends_with(".hks")
        {
            last.push_str(".hks");
        }
        return parts.join("/");
    }
    String::new()
}

pub fn nested_story_folder(path: &str) -> Option<String> {
    let trimmed = path.strip_prefix("scripts/").unwrap_or(path);
    let parent = Path::new(trimmed).parent()?;
    let parent_str = parent.to_string_lossy();
    if parent_str.is_empty() {
        None
    } else {
        Some(parent_str.into_owned())
    }
}

pub fn display_script_name(path: &str) -> String {
    let file_name = Path::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(path);
    if file_name == "startup" {
        "Init (startup)".to_string()
    } else {
        capitalize_snake(file_name)
    }
}

fn pretty_folder_title(folder: &str) -> String {
    folder
        .split('/')
        .map(capitalize_snake)
        .collect::<Vec<_>>()
        .join("/")
}

fn compact_target_label(path: &str) -> String {
    let trimmed = path
        .strip_prefix("scripts/")
        .unwrap_or(path)
        .trim_end_matches(".hks");
    trimmed
        .split('/')
        .map(capitalize_snake)
        .collect::<Vec<_>>()
        .join("/")
}

fn capitalize_snake(s: &str) -> String {
    s.split('_')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect::<String>()
}

fn leading_description(source: &str) -> String {
    let lines: Vec<String> = source
        .lines()
        .take(3)
        .take_while(|l| l.trim().starts_with("//"))
        .map(|l| l.trim().trim_start_matches("//").trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();
    if lines.is_empty() {
        "Story script".to_string()
    } else {
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_subfolders_and_marks_choice_edges_conditional() {
        let mut docs = BTreeMap::new();
        docs.insert(
            "startup.hks".into(),
            "// Boot\nstory.goto(@scripts.entry)\n".into(),
        );
        docs.insert(
            "scripts/entry.hks".into(),
            "choice {\n    option(\"A\") { story.goto(@route_a.day1) }\n}\n".into(),
        );
        docs.insert(
            "scripts/route_a/day1.hks".into(),
            "story.goto(@day2)\n".into(),
        );
        docs.insert(
            "scripts/route_a/day2.hks".into(),
            "story.goto(@super.entry)\n".into(),
        );

        let graph = build_story_graph(&docs, "startup.hks", &BTreeMap::new());
        assert!(graph.node("folder:route_a").is_some());
        assert!(graph.node("script:startup.hks").is_some());
        assert!(graph.node("script:scripts/entry.hks").is_some());

        // Transitions targeting `scripts/entry.hks` (startup -> entry and route_a/day2 -> entry)
        // are marked `is_entry_target` and do not draw outgoing wires.
        let startup_node = graph.node("script:startup.hks").expect("startup node");
        assert_eq!(startup_node.outgoing_ports.len(), 1);
        assert!(startup_node.outgoing_ports[0].is_entry_target);
        assert!(
            !graph.edges.iter().any(|e| e.source_node_id == "script:startup.hks"),
            "to-entry node should not emit an outgoing wire"
        );

        let route_a_node = graph.node("folder:route_a").expect("route_a node");
        assert!(
            route_a_node
                .outgoing_ports
                .iter()
                .any(|p| p.target_script == "scripts/entry.hks" && p.is_entry_target)
        );
        assert!(
            !graph.edges.iter().any(|e| e.target_script == "scripts/entry.hks"),
            "no wire should target entry script"
        );

        // Choice edge from entry -> route_a should be dashed (conditional = true).
        let choice_edge = graph
            .edges
            .iter()
            .find(|e| e.source_node_id == "script:scripts/entry.hks")
            .expect("choice edge");
        assert!(choice_edge.conditional);
        assert!(!choice_edge.is_call);
        assert_eq!(choice_edge.target_node_id, "folder:route_a");
    }

    #[test]
    fn distinguishes_direct_goto_conditional_goto_and_story_call() {
        let mut docs = BTreeMap::new();
        docs.insert(
            "startup.hks".into(),
            r#"
while true {
    let action = ui.open(.title, .{})
    if action == "start" {
        story.goto(@scripts.main)
    } else {
        if action == "extra" {
            story.call(@scripts.extra)
        }
    }
}
"#
            .into(),
        );
        docs.insert(
            "scripts/main.hks".into(),
            "story.call(@extra)\nstory.goto(@ending)\n".into(),
        );
        docs.insert("scripts/extra.hks".into(), "log(\"extra\")\n".into());
        docs.insert("scripts/ending.hks".into(), "log(\"end\")\n".into());

        let graph = build_story_graph(&docs, "startup.hks", &BTreeMap::new());

        let start_edge = graph
            .edges
            .iter()
            .find(|e| {
                e.source_node_id == "script:startup.hks"
                    && e.target_script == "scripts/main.hks"
            })
            .expect("conditional start goto");
        assert!(start_edge.conditional);
        assert!(!start_edge.is_call);

        let extra_call = graph
            .edges
            .iter()
            .find(|e| {
                e.source_node_id == "script:startup.hks"
                    && e.target_script == "scripts/extra.hks"
            })
            .expect("conditional extra call");
        assert!(extra_call.conditional);
        assert!(extra_call.is_call);

        let direct_call = graph
            .edges
            .iter()
            .find(|e| {
                e.source_node_id == "script:scripts/main.hks"
                    && e.target_script == "scripts/extra.hks"
            })
            .expect("direct call");
        assert!(!direct_call.conditional);
        assert!(direct_call.is_call);

        let direct_goto = graph
            .edges
            .iter()
            .find(|e| {
                e.source_node_id == "script:scripts/main.hks"
                    && e.target_script == "scripts/ending.hks"
            })
            .expect("direct goto");
        assert!(!direct_goto.conditional);
        assert!(!direct_goto.is_call);
    }

    #[test]
    fn auto_layout_orders_fanout_and_untangles_bipartite_crossings() {
        let mut docs = BTreeMap::new();
        docs.insert("startup.hks".into(), "story.goto(@scripts.hub)\n".into());
        // Hub branches to z_branch (port 0) and a_branch (port 1) — alphabetical order would cross!
        docs.insert(
            "scripts/hub.hks".into(),
            r#"choice {
    option("Top Branch") {
        story.goto(@z_branch)
    }
    option("Bottom Branch") {
        story.goto(@a_branch)
    }
}
"#
            .into(),
        );
        // z_branch goes to end_a, a_branch goes to end_z — also reversed alphabetically!
        docs.insert("scripts/z_branch.hks".into(), "story.goto(@end_a)\n".into());
        docs.insert("scripts/a_branch.hks".into(), "story.goto(@end_z)\n".into());
        docs.insert("scripts/end_a.hks".into(), "\"Narrator\": \"End A\"\n".into());
        docs.insert("scripts/end_z.hks".into(), "\"Narrator\": \"End Z\"\n".into());

        let graph = build_story_graph(&docs, "startup.hks", &BTreeMap::new());
        let y_of = |script: &str| {
            let id = graph.node_for_script(script).unwrap();
            graph.node(id).unwrap().position.y
        };
        assert!(
            y_of("scripts/z_branch.hks") < y_of("scripts/a_branch.hks"),
            "port 0 target (z_branch) must sit above port 1 target (a_branch): {} vs {}",
            y_of("scripts/z_branch.hks"),
            y_of("scripts/a_branch.hks"),
        );
        assert!(
            y_of("scripts/end_a.hks") < y_of("scripts/end_z.hks"),
            "end_a (from top branch) must sit above end_z (from bottom branch): {} vs {}",
            y_of("scripts/end_a.hks"),
            y_of("scripts/end_z.hks"),
        );
    }

    #[test]
    fn option_folds_multiple_calls_into_primary_goto_and_demotes_high_indegree_portal() {
        let mut docs = BTreeMap::new();
        docs.insert("startup.hks".into(), "story.goto(@scripts.hub)\n".into());
        docs.insert(
            "scripts/hub.hks".into(),
            r#"choice {
    option("Complex Branch") {
        story.call(@fx)
        story.call(@shop)
        story.goto(@next)
    }
    option("Calls Only") {
        story.call(@fx)
        story.call(@shop)
    }
}
"#
            .into(),
        );
        docs.insert("scripts/fx.hks".into(), "\"N\": \"fx\"\n".into());
        docs.insert("scripts/shop.hks".into(), "\"N\": \"shop\"\n".into());
        docs.insert("scripts/next.hks".into(), "story.call(@common)\n".into());
        docs.insert("scripts/s1.hks".into(), "story.call(@common)\n".into());
        docs.insert("scripts/s2.hks".into(), "story.call(@common)\n".into());
        docs.insert("scripts/s3.hks".into(), "story.call(@common)\n".into());
        docs.insert("scripts/common.hks".into(), "\"N\": \"shared utility\"\n".into());

        let graph = build_story_graph(&docs, "startup.hks", &BTreeMap::new());

        let hub = graph.node("script:scripts/hub.hks").expect("hub node");
        // Option 1 folds fx + shop into `-> next`, Option 2 folds shop into `call fx`: 2 ports total!
        assert_eq!(hub.outgoing_ports.len(), 2, "ports: {:?}", hub.outgoing_ports);
        assert_eq!(hub.outgoing_ports[0].target_script, "scripts/next.hks");
        assert!(!hub.outgoing_ports[0].is_call);
        assert_eq!(hub.outgoing_ports[0].via_calls, vec!["Fx", "Shop"]);
        assert_eq!(hub.outgoing_ports[1].target_script, "scripts/fx.hks");
        assert!(hub.outgoing_ports[1].is_call);
        assert_eq!(hub.outgoing_ports[1].via_calls, vec!["Shop"]);

        // `common.hks` is referenced by 4 distinct source nodes (next, s1, s2, s3) -> auto-portal!
        let s1 = graph.node("script:scripts/s1.hks").expect("s1");
        assert!(s1.outgoing_ports[0].is_entry_target);
        assert!(
            !graph
                .edges
                .iter()
                .any(|e| e.target_script == "scripts/common.hks"),
            "high-indegree common.hks should be demoted to portal badges with no spiderweb wires"
        );
    }

    #[test]
    fn nested_chapter_entry_keeps_wire_and_folder_dedups_duplicate_cross_folder_ports() {
        let mut docs = BTreeMap::new();
        docs.insert("startup.hks".into(), "story.goto(@system)\n".into());
        docs.insert(
            "system.hks".into(),
            "story.goto(@scripts.chapter01.entry)\n".into(),
        );
        docs.insert(
            "scripts/chapter01/entry.hks".into(),
            "story.call(@adv01)\n".into(),
        );
        docs.insert(
            "scripts/chapter01/adv01.hks".into(),
            "story.goto(@super.chapter02.adv01)\n".into(),
        );
        docs.insert(
            "scripts/chapter01/bad01.hks".into(),
            "story.goto(@super.common.bad_end)\n".into(),
        );
        docs.insert(
            "scripts/chapter01/bad02.hks".into(),
            "story.goto(@super.common.bad_end)\n".into(),
        );
        docs.insert("scripts/chapter02/adv01.hks".into(), "\"N\": \"ch2\"\n".into());
        docs.insert("scripts/common/bad-end.hks".into(), "\"N\": \"bad\"\n".into());

        let graph = build_story_graph(&docs, "startup.hks", &BTreeMap::new());
        // `system.hks` -> `scripts/chapter01/entry.hks` must keep its wire (not demoted to entry portal).
        assert!(
            graph
                .edges
                .iter()
                .any(|e| e.source_node_id == "script:system.hks"
                    && e.target_node_id == "folder:chapter01"),
            "nested chapter entry.hks must keep incoming wire; edges={:?}",
            graph.edges
        );
        // `bad01` and `bad02` inside `chapter01` both going to `common/bad-end.hks` collapse to 1 port!
        let ch1 = graph.node("folder:chapter01").expect("chapter01 folder");
        let bad_ports = ch1
            .outgoing_ports
            .iter()
            .filter(|p| p.target_script == "scripts/common/bad-end.hks")
            .count();
        assert_eq!(bad_ports, 1, "duplicate cross-folder ports should collapse on Folder card");
    }

    #[test]
    fn script_cfg_builds_semantic_blocks_folds_micro_ifs_and_maps_lines() {
        let src = r#"let visited = false
if !visited {
    visited = true
}
"Narrator": "Before branch."
if score >= 10 {
    "Hero": "High score!"
} else {
    "Hero": "Try again."
}
choice("Pick") {
    option("Go A") {
        "Guide": "Going A"
        story.goto(@route_a.day1)
    }
    option("Stay") {
        "Guide": "Staying"
    }
}
"Narrator": "After choice."
"#;
        // Default mode folds the tiny `if !visited { visited = true }` into Block #1.
        let empty_ret = BTreeMap::new();
        let cfg_compact = build_script_cfg_graph("scripts/entry.hks", src, false, &empty_ret);
        let branch_count_compact = cfg_compact
            .nodes
            .iter()
            .filter(|n| {
                matches!(
                    n.kind,
                    GraphNodeKind::Block {
                        block_kind: BasicBlockKind::Branch,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(
            branch_count_compact, 1,
            "micro-if should fold into sequence block; nodes={:?}",
            cfg_compact.nodes
        );

        // Expand-all mode exposes BOTH `if` statements as Branch nodes.
        let cfg_expanded = build_script_cfg_graph("scripts/entry.hks", src, true, &empty_ret);
        let branch_count_expanded = cfg_expanded
            .nodes
            .iter()
            .filter(|n| {
                matches!(
                    n.kind,
                    GraphNodeKind::Block {
                        block_kind: BasicBlockKind::Branch,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(branch_count_expanded, 2);

        // Choice node exists, `Go A` terminates with external goto portal (no fallthrough to After choice),
        // while `Stay` falls through and converges into `"After choice."`!
        let choice_node = cfg_compact
            .nodes
            .iter()
            .find(|n| {
                matches!(
                    n.kind,
                    GraphNodeKind::Block {
                        block_kind: BasicBlockKind::Choice,
                        ..
                    }
                )
            })
            .expect("choice block");
        assert_eq!(choice_node.outgoing_ports.len(), 2);

        let after_block = cfg_compact
            .block_for_line(20)
            .expect("line 20 maps to final block");
        let incoming_to_after = cfg_compact
            .edges
            .iter()
            .filter(|e| e.target_node_id == after_block)
            .count();
        assert_eq!(
            incoming_to_after, 1,
            "only Stay option falls through to After choice; Go A terminated with goto"
        );
    }

    #[test]
    fn folds_sequential_call_playlist_and_stops_at_non_returning_callee() {
        let mut docs: BTreeMap<String, String> = BTreeMap::new();
        docs.insert(
            "scripts/ch01/entry.hks".into(),
            "story.call(@adv01)\nstory.call(@adv02)\nstory.call(@diverge)\nstory.call(@dead)\nstory.goto(@super.system)\n".into(),
        );
        docs.insert("scripts/ch01/adv01.hks".into(), "\"A\": \"Scene 1\"\n".into());
        docs.insert(
            "scripts/ch01/adv02.hks".into(),
            // Partial goto (only inside `if` without `else`): still may return!
            "if bad {\n    story.goto(@bad_end)\n}\n\"A\": \"Scene 2\"\n".into(),
        );
        docs.insert(
            "scripts/ch01/diverge.hks".into(),
            // Unconditional goto: NEVER returns to caller!
            "\"A\": \"Point of no return\"\nstory.goto(@next_chapter)\n".into(),
        );
        docs.insert("scripts/ch01/dead.hks".into(), "\"A\": \"Unreachable\"\n".into());
        docs.insert("scripts/ch01/bad_end.hks".into(), "\"A\": \"Bad end\"\n".into());
        docs.insert("scripts/ch01/next_chapter.hks".into(), "\"A\": \"Ch2\"\n".into());
        docs.insert("scripts/system.hks".into(), "\"Sys\": \"Title\"\n".into());

        let cache: BTreeMap<String, CachedScriptAnalysis> = docs
            .iter()
            .map(|(p, src)| (p.clone(), CachedScriptAnalysis::from_source(p, src)))
            .collect();
        let may_return = compute_script_may_return_cached(&cache);
        assert_eq!(may_return.get("scripts/ch01/adv01.hks"), Some(&true));
        assert_eq!(may_return.get("scripts/ch01/adv02.hks"), Some(&true));
        assert_eq!(may_return.get("scripts/ch01/diverge.hks"), Some(&false));

        let folder = build_folder_subgraph_cached(
            |p| docs.get(p).map(String::as_str),
            &cache,
            "ch01",
            "startup.hks",
            &may_return,
            None,
        );
        let seq_edges: Vec<(&str, &str)> = folder
            .edges
            .iter()
            .filter(|e| e.is_sequence_chain)
            .map(|e| (e.source_node_id.as_str(), e.target_node_id.as_str()))
            .collect();

        // Linear chain: entry ⇢ adv01 ⇢ adv02 ⇢ diverge (stops at diverge; NO edge to dead or system!)
        assert_eq!(
            seq_edges,
            vec![
                ("script:scripts/ch01/entry.hks", "script:scripts/ch01/adv01.hks"),
                ("script:scripts/ch01/adv01.hks", "script:scripts/ch01/adv02.hks"),
                ("script:scripts/ch01/adv02.hks", "script:scripts/ch01/diverge.hks"),
            ]
        );
        // Unreachable `story.call("dead.hks")` and `story.goto("../system.hks")` after `diverge.hks` are pruned!
        assert!(
            !folder
                .edges
                .iter()
                .any(|e| e.target_script == "scripts/ch01/dead.hks"),
            "unreachable call after diverging callee must not create an edge"
        );
        assert!(
            !folder
                .node("script:scripts/ch01/entry.hks")
                .unwrap()
                .outgoing_ports
                .iter()
                .any(|p| p.target_script == "scripts/system.hks"),
            "unreachable goto after diverging callee must not create a live port"
        );

        // Unreachable warning is emitted on the line right after `story.call("diverge.hks")`.
        let warnings = find_unreachable_after_navigation(&docs, &may_return);
        assert_eq!(warnings.len(), 1, "warnings: {warnings:?}");
        assert_eq!(warnings[0].path, "scripts/ch01/entry.hks");
        assert_eq!(warnings[0].line, 4);
        assert!(warnings[0].message.contains("diverge"));

        // Level-3 CFG splits at `story.call("diverge.hks")` and leaves the dead goto disconnected.
        let cfg = build_script_cfg_graph(
            "scripts/ch01/entry.hks",
            &docs["scripts/ch01/entry.hks"],
            false,
            &may_return,
        );
        assert_eq!(cfg.nodes.len(), 2, "should split into reachable + unreachable blocks");
        assert!(cfg.edges.is_empty(), "diverging block must have no fallthrough edge to dead block");
    }

    #[test]
    fn folder_preview_orders_scripts_by_cfg_with_diamonds_and_cycles() {
        let mut docs = BTreeMap::new();
        docs.insert(
            "startup.hks".into(),
            "story.goto(@scripts.ch01.z_intro)\n".into(),
        );
        // Externally entered `z_intro` (alphabetically last!) must come FIRST, followed by
        // `branch_a` and `branch_b` before their diamond merge `a_merge`, while handling a
        // cycle `branch_b -> z_intro` cleanly without looping or dropping scripts.
        docs.insert(
            "scripts/ch01/z_intro.hks".into(),
            "choice {\n    option(\"A\") { story.goto(@branch_a) }\n    option(\"B\") { story.goto(@branch_b) }\n}\n".into(),
        );
        docs.insert(
            "scripts/ch01/branch_a.hks".into(),
            "story.goto(@a_merge)\n".into(),
        );
        docs.insert(
            "scripts/ch01/branch_b.hks".into(),
            "if retry {\n    story.goto(@z_intro)\n}\nstory.goto(@a_merge)\n".into(),
        );
        docs.insert(
            "scripts/ch01/a_merge.hks".into(),
            "\"End\": \"Done\"\n".into(),
        );

        let graph = build_story_graph(&docs, "startup.hks", &BTreeMap::new());
        let folder = graph.node("folder:ch01").expect("ch01 folder");
        let GraphNodeKind::Folder { scripts, .. } = &folder.kind else {
            panic!("expected folder node");
        };
        assert_eq!(
            scripts,
            &vec![
                "scripts/ch01/z_intro.hks".to_string(),
                "scripts/ch01/branch_a.hks".to_string(),
                "scripts/ch01/branch_b.hks".to_string(),
                "scripts/ch01/a_merge.hks".to_string(),
            ]
        );
    }

    #[test]
    fn script_cfg_emits_nested_loop_group_frames_excluding_post_loop_blocks() {
        let src = r#"
"A": "Before loop"
while round < 3 {
    "A": "Outer step"
    while sub < 2 {
        "A": "Inner step"
    }
}
"A": "After loop"
"#;
        let cfg = build_script_cfg_graph("loop_test.hks", src, true, &BTreeMap::new());
        assert_eq!(cfg.groups.len(), 2, "expected outer + inner loop frames");
        assert_eq!(cfg.groups[0].depth, 0);
        assert_eq!(cfg.groups[1].depth, 1);
        assert_eq!(cfg.groups[0].title, "while round < 3");
        assert_eq!(cfg.groups[1].title, "while sub < 2");

        // Outer frame encloses all inner frame members; neither encloses the before/after blocks.
        for inner_id in &cfg.groups[1].member_node_ids {
            assert!(
                cfg.groups[0].member_node_ids.contains(inner_id),
                "outer loop frame must include inner member {inner_id}"
            );
        }
        let first_block = &cfg.nodes.first().unwrap().id;
        let last_block = &cfg.nodes.last().unwrap().id;
        assert!(!cfg.groups[0].member_node_ids.contains(first_block));
        assert!(!cfg.groups[0].member_node_ids.contains(last_block));
    }

    #[test]
    fn script_cfg_tracks_cross_block_await_links_without_polluting_layout_edges() {
        let src = r#"
let same = par {
    wait(0.2s)
}
same.await()
let cross = par {
    bg("bg/room").fade(0.5s)
    wait(0.2s)
}
if ready {
    "Alice": "Inside branch"
} else {
    "Bob": "Other branch"
}
cross.await()
"#;
        let cfg = build_script_cfg_graph("async_cfg.hks", src, true, &BTreeMap::new());
        // `same` is adjacent/same-block -> 0 cross-block links.
        // `cross` spans across the `if/else` into the merge block -> 1 cross-block link.
        assert_eq!(cfg.cross_block_tasks.len(), 1);
        let link = &cfg.cross_block_tasks[0];
        assert_eq!(link.handle, "cross");
        assert_ne!(link.producer_block_id, link.consumer_block_id);
        let prod_node = cfg.node(&link.producer_block_id).expect("producer block");
        let cons_node = cfg.node(&link.consumer_block_id).expect("consumer block");
        assert!(prod_node.task_chips.iter().any(|c| c.is_producer && c.handle == "cross"));
        assert!(cons_node.task_chips.iter().any(|c| !c.is_producer && c.handle == "cross"));

        // Verify `par { ... }` renders as inline `║ Parallel` preview inside the Basic Block
        let GraphNodeKind::Block { preview_lines, .. } = &prod_node.kind else {
            panic!("expected block node");
        };
        assert!(
            preview_lines.iter().any(|l| l.contains("Parallel")),
            "expected inline Parallel badge in preview_lines, got {preview_lines:?}"
        );

        // Verify the cross-block link was NOT added to CFG layout edges.
        assert!(
            !cfg.edges.iter().any(|e| {
                e.source_node_id == link.producer_block_id
                    && e.target_node_id == link.consumer_block_id
            }),
            "cross-block await link must not pollute Sugiyama CFG edges"
        );
    }

    #[test]
    fn cfg_tracks_conditional_values_and_only_follows_live_paths() {
        let path = "entry.hks";
        let source = r#"let first = if skip { story.goto(@skip) } else { 1 }
show(if alt { story.goto(@left) } else { story.goto(@right) })
story.goto(@unreachable)
"#;
        let entry = CachedScriptAnalysis::from_source(path, source);
        let cache = BTreeMap::from([(path.to_string(), entry)]);
        let may_return = compute_script_may_return_cached(&cache);
        assert_eq!(may_return.get(path), Some(&false));
        let links = extract_script_links_cached(path, source, &cache[path], &may_return);
        let targets: Vec<_> = links.iter()
            .map(|link| (link.target_script.as_str(), link.condition.as_deref()))
            .collect();
        assert_eq!(targets, [
            ("skip.hks", Some("if skip")),
            ("left.hks", Some("if alt")),
            ("right.hks", Some("else")),
        ]);
        let docs = BTreeMap::from([(path.to_string(), source.to_string())]);
        let warnings = find_unreachable_after_navigation(&docs, &may_return);
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].line, 3);
        let cfg = build_script_cfg_graph(path, source, true, &may_return);
        assert!(cfg.nodes.iter().any(|n| matches!(n.kind, GraphNodeKind::Block {
            block_kind: BasicBlockKind::Branch, ..
        })));
    }

    #[test]
    fn conditional_destinations_preserve_each_edge_and_call_fallthrough() {
        let path = "entry.hks";
        let source = "story.call(if night { @moon } else { @sun })\nstory.goto(if north { @a } else if east { @b } else { @c })";
        let entry = CachedScriptAnalysis::from_source(path, source);
        let mut may_return = BTreeMap::from([("moon.hks".into(), false), ("sun.hks".into(), true)]);
        let links = extract_script_links_cached(path, source, &entry, &may_return);
        let edges: Vec<_> = links.iter().map(|link| {
            (link.target_script.as_str(), link.condition.as_deref(), link.is_call)
        }).collect();
        assert_eq!(edges, [
            ("moon.hks", Some("if night"), true),
            ("sun.hks", Some("else"), true),
            ("a.hks", Some("if north"), false),
            ("b.hks", Some("if east"), false),
            ("c.hks", Some("else"), false),
        ]);
        may_return.insert("sun.hks".into(), false);
        assert_eq!(extract_script_links_cached(path, source, &entry, &may_return).len(), 2);
    }

    #[test]
    fn cfg_handles_break_continue_and_else_if() {
        let src = r#"
var i: Int = 0
while true {
    i = i + 1
    if i == 1 {
        continue
    } else if i == 2 {
        "Hero": "Middle"
    } else {
        break
    }
}
"Hero": "After loop"
"#;
        let cfg = build_script_cfg_graph("loop_cf.hks", src, true, &BTreeMap::new());
        let loop_node = cfg
            .nodes
            .iter()
            .find(|n| matches!(n.kind, GraphNodeKind::Block { block_kind: BasicBlockKind::Loop, .. }))
            .expect("loop node");
        let branch_node = cfg
            .nodes
            .iter()
            .find(|n| matches!(n.kind, GraphNodeKind::Block { block_kind: BasicBlockKind::Branch, .. }))
            .expect("branch node");
        // Flattened `if / else if / else` arms on a single Branch node
        let labels: Vec<&str> = branch_node
            .outgoing_ports
            .iter()
            .map(|p| p.target_label.as_str())
            .collect();
        assert!(labels.contains(&"then"), "missing then port: {labels:?}");
        assert!(labels.contains(&"else if #1"), "missing else if port: {labels:?}");
        assert!(labels.contains(&"else"), "missing else port: {labels:?}");

        // Continue block must point back to Loop node with a `continue` edge
        let has_continue_edge = cfg.nodes.iter().any(|n| {
            n.outgoing_ports
                .iter()
                .any(|p| p.target_label == "continue" && p.target_node_id == loop_node.id)
        });
        assert!(has_continue_edge, "expected continue back-edge to loop node");

        // Break block must connect out of the `while true` loop into the post-loop block!
        let after_loop_node = cfg
            .nodes
            .iter()
            .find(|n| match &n.kind {
                GraphNodeKind::Block { preview_lines, .. } => {
                    preview_lines.iter().any(|l| l.contains("After loop"))
                }
                _ => false,
            })
            .expect("post-loop block reachable via break");
        let has_break_edge = cfg.nodes.iter().any(|n| {
            n.outgoing_ports
                .iter()
                .any(|p| p.target_label == "break" && p.target_node_id == after_loop_node.id)
        });
        assert!(has_break_edge, "expected break edge into post-loop block");

        // `while true` with a `break` must NOT flag the post-loop statement as unreachable
        let parsed = hiraku_script::parse_program(src).expect("parse");
        let mut warnings = Vec::new();
        collect_unreachable_in_stmts(
            "loop_cf.hks",
            &CfgLineIndex::new(src),
            &parsed.statements,
            &BTreeMap::new(),
            &mut warnings,
        );
        assert!(warnings.is_empty(), "unexpected unreachable warnings: {warnings:?}");
    }

    #[test]
    fn extracts_countdown_on_expire_conditional_navigation_edges() {
        let mut docs = BTreeMap::new();
        docs.insert(
            "startup.hks".to_string(),
            concat!(
                "let t = clock.countdown().time(10s).onExpire(@timeout_end)\n",
                "t.onExpire(@alt_timeout)\n",
                "\"Narrator\": \"Hurry!\"\n",
                "story.goto(@normal_end)\n",
            )
            .to_string(),
        );
        docs.insert("timeout_end.hks".to_string(), "\"Narrator\": \"Too slow.\"\n".to_string());
        docs.insert("alt_timeout.hks".to_string(), "\"Narrator\": \"Alt timeout.\"\n".to_string());
        docs.insert("normal_end.hks".to_string(), "\"Narrator\": \"Made it.\"\n".to_string());

        let graph = build_story_graph(&docs, "startup.hks", &BTreeMap::new());
        let startup = graph.node("script:startup.hks").expect("startup node");
        let timeout_port = startup
            .outgoing_ports
            .iter()
            .find(|p| p.target_script == "timeout_end.hks")
            .expect("onExpire(@timeout_end) port extracted");
        assert!(timeout_port.conditional, "onExpire edge must be conditional/dashed");
        assert!(!timeout_port.is_call, "onExpire is a goto transition");
        assert_eq!(timeout_port.condition_summary.as_deref(), Some("on expire"));

        let alt_port = startup
            .outgoing_ports
            .iter()
            .find(|p| p.target_script == "alt_timeout.hks")
            .expect("t.onExpire(@alt_timeout) port extracted");
        assert!(alt_port.conditional);
        assert_eq!(alt_port.condition_summary.as_deref(), Some("on expire"));

        let normal_port = startup
            .outgoing_ports
            .iter()
            .find(|p| p.target_script == "normal_end.hks")
            .expect("following story.goto still reachable after onExpire");
        assert!(!normal_port.conditional);

        assert!(
            graph.edges.iter().any(|e| {
                e.source_node_id == "script:startup.hks"
                    && e.target_node_id == "script:timeout_end.hks"
                    && e.conditional
            }),
            "expected conditional GraphEdge for onExpire"
        );
    }
}
