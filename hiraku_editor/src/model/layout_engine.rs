//! Layered DAG auto-layout engine.
//!
//! References:
//! - K. Sugiyama, S. Tagawa, M. Toda (1981), *"Methods for Visual Understanding of
//!   Hierarchical System Structures"*, IEEE Trans. SMC, 11(2), 109–125.
//! - E. R. Gansner, E. Koutsofios, S. C. North, K.-P. Vo (1993), *"A Technique for Drawing
//!   Directed Graphs"*, IEEE Trans. Software Engineering, 19(3), 214–230.
//! - U. Brandes, B. Köpf (2001), *"Fast and Simple Horizontal Coordinate Assignment"*,
//!   Graph Drawing (GD 2001), LNCS 2265, pp. 31–44, Springer.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use bevy::math::Vec2;

use super::graph::{BasicBlockKind, GraphNodeData, GraphNodeKind, StoryGraph};

const BASE_X: f32 = 44.0;
const BASE_Y: f32 = 44.0;
const COL_SPACING: f32 = 340.0;
const ROW_GAP: f32 = 30.0;
const COMPONENT_GAP: f32 = 72.0;
const DUMMY_HEIGHT: f32 = 18.0;
const SINGLETON_GRID_COLS: usize = 5;
const WRAP_TRIGGER_LAYERS: usize = 10;
const WRAP_MIN_COLS: usize = 5;
const WRAP_IDEAL_COLS: usize = 7;
const WRAP_MAX_COLS: usize = 9;
const WRAP_SEARCH_MAX_COLS: usize = 14;
const WRAP_ROW_GAP: f32 = 76.0;
const GROUP_CARD_WIDTH: f32 = 236.0;
const GROUP_PAD_SIDE: f32 = 22.0;
const GROUP_PAD_TOP: f32 = 42.0;
const GROUP_PAD_BOTTOM: f32 = 20.0;

/// Computes clean left-to-right coordinates for all nodes in `graph`, anchored around
/// `startup_script` (or the primary entry root).
pub fn compute_layered_layout(graph: &mut StoryGraph, startup_script: &str) {
    let n = graph.nodes.len();
    if n == 0 {
        return;
    }

    let id_to_idx: BTreeMap<String, usize> = graph
        .nodes
        .iter()
        .enumerate()
        .map(|(i, node)| (node.id.clone(), i))
        .collect();

    let root_idx = graph
        .script_to_node
        .get(startup_script)
        .and_then(|id| id_to_idx.get(id).copied())
        .or_else(|| {
            // In Level-3 Script CFG, `block:0` is always the script entry block.
            id_to_idx.get("block:0").copied()
        });

    let node_heights: Vec<f32> = graph.nodes.iter().map(estimate_node_height).collect();
    let port_counts: Vec<usize> = graph
        .nodes
        .iter()
        .map(|node| node.outgoing_ports.len().max(1))
        .collect();
    let is_branch_hub: Vec<bool> = graph
        .nodes
        .iter()
        .map(|node| match &node.kind {
            GraphNodeKind::Block { block_kind, .. } => {
                matches!(block_kind, BasicBlockKind::Branch | BasicBlockKind::Choice)
            }
            _ => node.outgoing_ports.iter().filter(|p| p.conditional).count() >= 2,
        })
        .collect();

    // Collect directed logical edges (all outgoing ports pointing to another node in this graph)
    // and visible wire edges (with exact port index for port-aware crossing minimization).
    #[derive(Clone, Copy)]
    struct RawEdge {
        u: usize,
        port_idx: usize,
        v: usize,
        visible: bool,
        weight: i32,
    }

    let mut visible_pairs: BTreeSet<(usize, usize)> = BTreeSet::new();
    let mut raw_edges: Vec<RawEdge> = Vec::new();
    // Map each node index to the set of group frame indices it belongs to, so intra-loop
    // edges receive slightly higher weight and row wrapping avoids splitting loop frames.
    let mut group_members: Vec<Vec<usize>> = Vec::with_capacity(graph.groups.len());
    let mut node_groups: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (g_idx, group) in graph.groups.iter().enumerate() {
        let mut members = Vec::new();
        for id in &group.member_node_ids {
            if let Some(&idx) = id_to_idx.get(id) {
                members.push(idx);
                node_groups[idx].push(g_idx);
            }
        }
        if !members.is_empty() {
            group_members.push(members);
        }
    }
    let shares_group = |u: usize, v: usize| -> bool {
        node_groups[u]
            .iter()
            .any(|g| node_groups[v].contains(g))
    };

    for edge in &graph.edges {
        if let (Some(&u), Some(&v)) = (
            id_to_idx.get(&edge.source_node_id),
            id_to_idx.get(&edge.target_node_id),
        ) && u != v
        {
            visible_pairs.insert((u, v));
            let base_weight = if edge.is_sequence_chain || !edge.conditional {
                2
            } else {
                1
            };
            raw_edges.push(RawEdge {
                u,
                port_idx: edge.source_port_index,
                v,
                visible: true,
                weight: base_weight + if shares_group(u, v) { 2 } else { 0 },
            });
        }
    }
    for (u, node) in graph.nodes.iter().enumerate() {
        for port in &node.outgoing_ports {
            if let Some(&v) = id_to_idx.get(&port.target_node_id)
                && u != v
                && !visible_pairs.contains(&(u, v))
            {
                raw_edges.push(RawEdge {
                    u,
                    port_idx: port.port_index,
                    v,
                    visible: false,
                    weight: 1,
                });
            }
        }
    }

    // 1. Decompose into weakly connected components so disconnected subgraphs & isolated
    //    scripts pack neatly below the main story graph instead of stretching horizontally.
    let mut undirected: Vec<Vec<usize>> = vec![Vec::new(); n];
    for e in &raw_edges {
        undirected[e.u].push(e.v);
        undirected[e.v].push(e.u);
    }
    let mut visited = vec![false; n];
    let mut components: Vec<Vec<usize>> = Vec::new();
    for start in 0..n {
        if visited[start] {
            continue;
        }
        let mut comp = Vec::new();
        let mut q = VecDeque::new();
        visited[start] = true;
        q.push_back(start);
        while let Some(u) = q.pop_front() {
            comp.push(u);
            for &w in &undirected[u] {
                if !visited[w] {
                    visited[w] = true;
                    q.push_back(w);
                }
            }
        }
        comp.sort_unstable();
        components.push(comp);
    }

    // Order components: primary root component first, then larger components descending,
    // with isolated singletons grouped neatly at the end.
    components.sort_by(|a, b| {
        let a_root = root_idx.is_some_and(|r| a.binary_search(&r).is_ok());
        let b_root = root_idx.is_some_and(|r| b.binary_search(&r).is_ok());
        b_root
            .cmp(&a_root)
            .then_with(|| b.len().cmp(&a.len()))
            .then_with(|| a.first().cmp(&b.first()))
    });

    let mut multi_comps: Vec<Vec<usize>> = Vec::new();
    let mut singletons: Vec<usize> = Vec::new();
    for comp in components {
        if comp.len() == 1 && root_idx != Some(comp[0]) {
            singletons.push(comp[0]);
        } else {
            multi_comps.push(comp);
        }
    }

    let mut y_cursor = BASE_Y;

    // 2. Run the full Sugiyama + Network Simplex + Dummy Nodes + Brandes–Köpf pipeline per component.
    for comp in multi_comps {
        let comp_len = comp.len();
        let mut global_to_local: BTreeMap<usize, usize> = BTreeMap::new();
        for (li, &gi) in comp.iter().enumerate() {
            global_to_local.insert(gi, li);
        }

        let local_root = root_idx.and_then(|r| global_to_local.get(&r).copied());
        let local_heights: Vec<f32> = comp.iter().map(|&gi| node_heights[gi]).collect();
        let local_ports: Vec<usize> = comp.iter().map(|&gi| port_counts[gi]).collect();
        let local_branch_hubs: Vec<bool> = comp.iter().map(|&gi| is_branch_hub[gi]).collect();
        let local_edges: Vec<LocalEdge> = raw_edges
            .iter()
            .filter_map(|e| {
                let lu = *global_to_local.get(&e.u)?;
                let lv = *global_to_local.get(&e.v)?;
                Some(LocalEdge {
                    u: lu,
                    port_idx: e.port_idx,
                    v: lv,
                    visible: e.visible,
                    weight: e.weight,
                })
            })
            .collect();

        let local_groups: Vec<Vec<usize>> = group_members
            .iter()
            .filter_map(|members| {
                let local: Vec<usize> = members
                    .iter()
                    .filter_map(|gi| global_to_local.get(gi).copied())
                    .collect();
                (local.len() >= 2).then_some(local)
            })
            .collect();

        let local_positions = layout_connected_component(
            comp_len,
            local_root,
            &local_heights,
            &local_ports,
            &local_branch_hubs,
            &local_edges,
            &local_groups,
        );

        // Normalize component bounding box and stack at `y_cursor`.
        let min_y = local_positions
            .iter()
            .map(|p| p.y)
            .fold(f32::INFINITY, f32::min);
        let shift_y = if min_y.is_finite() {
            y_cursor - min_y
        } else {
            y_cursor
        };
        let mut max_bottom = y_cursor;
        for (li, &gi) in comp.iter().enumerate() {
            let pos = Vec2::new(local_positions[li].x, local_positions[li].y + shift_y);
            graph.nodes[gi].position = pos;
            max_bottom = max_bottom.max(pos.y + node_heights[gi]);
        }
        y_cursor = max_bottom + COMPONENT_GAP;
    }

    // 3. Pack isolated single-node scripts into compact rows below connected components.
    if !singletons.is_empty() {
        let mut row_y = y_cursor;
        for chunk in singletons.chunks(SINGLETON_GRID_COLS) {
            let mut row_max_h = 0.0f32;
            for (c, &gi) in chunk.iter().enumerate() {
                graph.nodes[gi].position = Vec2::new(BASE_X + c as f32 * COL_SPACING, row_y);
                row_max_h = row_max_h.max(node_heights[gi]);
            }
            row_y += row_max_h + ROW_GAP;
        }
    }
}

#[derive(Clone, Copy)]
struct LocalEdge {
    u: usize,
    port_idx: usize,
    v: usize,
    visible: bool,
    weight: i32,
}

#[derive(Clone, Copy)]
struct DagEdge {
    u: usize,
    port_idx: usize,
    v: usize,
    visible: bool,
    weight: i32,
    reversed: bool,
}

/// Executes the 5-stage layered layout pipeline on a single connected component:
/// 1. Cycle breaking (DFS back-edge reversal from prioritized root)
/// 2. Network Simplex optimal layer assignment (Gansner et al. 1993)
/// 3. Virtual dummy node insertion for edges spanning > 1 layer (Sugiyama 1981)
/// 4. Port-aware barycenter + adjacent-swap crossing minimization
/// 5. Brandes–Köpf (2001) 4-quadrant balanced vertical alignment with variable heights
fn layout_connected_component(
    n: usize,
    root: Option<usize>,
    heights: &[f32],
    port_counts: &[usize],
    is_branch_hub: &[bool],
    edges: &[LocalEdge],
    groups: &[Vec<usize>],
) -> Vec<Vec2> {
    if n == 0 {
        return Vec::new();
    }
    if n == 1 {
        return vec![Vec2::new(BASE_X, 0.0)];
    }

    // --- Stage 1: Cycle Breaking ---
    let dag_edges = break_cycles_dfs(n, root, edges);

    // --- Stage 2: Network Simplex Layering (Gansner et al. 1993) ---
    let mut layer_of = network_simplex_layers(n, &dag_edges);
    // Pin explicit root to column 0 if it has no incoming DAG edges so entry stays leftmost.
    if let Some(r) = root {
        let has_in = dag_edges.iter().any(|e| e.v == r);
        if !has_in && layer_of[r] > 0 {
            layer_of[r] = 0;
        }
    }
    // Pull single-parent branch children tightly next to their `if`/`choice` hub so
    // short branch blocks stay visually grouped right beside the branching node.
    tighten_branch_children(n, &dag_edges, is_branch_hub, &mut layer_of);
    let max_layer = layer_of.iter().copied().max().unwrap_or(0);

    // --- Stage 3: Long-Edge Virtual Dummy Node Insertion ---
    // Only split visible edges (or all forward edges if none are visible) so dummy corridors
    // match actual rendered Bezier wires.
    let has_visible = dag_edges.iter().any(|e| e.visible && !e.reversed);
    let mut ext_layer: Vec<usize> = layer_of.clone();
    let mut ext_is_dummy: Vec<bool> = vec![false; n];
    let mut ext_height: Vec<f32> = heights.to_vec();
    let mut ext_port_count: Vec<usize> = port_counts.to_vec();

    #[derive(Clone, Copy)]
    struct UnitEdge {
        u: usize,
        /// Output port index on `u` when `u` is a real node (`0` for dummy nodes).
        port_idx: usize,
        v: usize,
        /// True when BOTH endpoints are dummy nodes (Brandes–Köpf inner segment).
        is_inner: bool,
    }

    let mut unit_edges: Vec<UnitEdge> = Vec::new();
    for e in &dag_edges {
        if has_visible && !e.visible {
            continue;
        }
        let lu = layer_of[e.u];
        let lv = layer_of[e.v];
        if lv <= lu {
            continue;
        }
        let span = lv - lu;
        if span == 1 {
            unit_edges.push(UnitEdge {
                u: e.u,
                port_idx: if e.reversed { 0 } else { e.port_idx },
                v: e.v,
                is_inner: false,
            });
        } else {
            let mut prev = e.u;
            let mut prev_port = if e.reversed { 0 } else { e.port_idx };
            let mut prev_dummy = false;
            for mid_layer in (lu + 1)..lv {
                let d_idx = ext_layer.len();
                ext_layer.push(mid_layer);
                ext_is_dummy.push(true);
                ext_height.push(DUMMY_HEIGHT);
                ext_port_count.push(1);
                unit_edges.push(UnitEdge {
                    u: prev,
                    port_idx: prev_port,
                    v: d_idx,
                    is_inner: prev_dummy,
                });
                prev = d_idx;
                prev_port = 0;
                prev_dummy = true;
            }
            unit_edges.push(UnitEdge {
                u: prev,
                port_idx: 0,
                v: e.v,
                is_inner: false,
            });
        }
    }

    let ext_n = ext_layer.len();
    let mut layers: Vec<Vec<usize>> = vec![Vec::new(); max_layer + 1];
    for (idx, &l) in ext_layer.iter().enumerate() {
        layers[l].push(idx);
    }

    // Build per-node adjacency lists in the unit-span extended graph.
    let mut out_adj: Vec<Vec<(usize, usize, bool)>> = vec![Vec::new(); ext_n]; // (v, port_idx, is_inner)
    let mut in_adj: Vec<Vec<(usize, usize, bool)>> = vec![Vec::new(); ext_n]; // (u, port_idx, is_inner)
    for e in &unit_edges {
        out_adj[e.u].push((e.v, e.port_idx, e.is_inner));
        in_adj[e.v].push((e.u, e.port_idx, e.is_inner));
    }

    // --- Stage 4: Port-Aware Barycenter + Adjacent-Swap Crossing Minimization ---
    minimize_crossings(&mut layers, &in_adj, &out_adj, &ext_port_count);

    // Prevent Brandes–Köpf from pulling a loop header vertically toward outside `exit loop`
    // successors instead of staying horizontally aligned with its own loop body.
    let mut group_boundary_conflicts: BTreeSet<(usize, usize)> = BTreeSet::new();
    if !groups.is_empty() {
        let mut membership: Vec<Vec<usize>> = vec![Vec::new(); n];
        for (gi, members) in groups.iter().enumerate() {
            for &m in members {
                if m < n {
                    membership[m].push(gi);
                }
            }
        }
        for e in &unit_edges {
            if e.u < n && e.v < n && !membership[e.u].is_empty() {
                let u_leaves_group = membership[e.u]
                    .iter()
                    .any(|g| !membership[e.v].contains(g));
                if u_leaves_group {
                    group_boundary_conflicts.insert((e.u, e.v));
                }
            }
        }
    }

    // --- Stage 5: Brandes–Köpf (2001) Four-Quadrant Balanced Vertical Alignment ---
    let top_y = brandes_kopf_vertical_placement(
        ext_n,
        &layers,
        &in_adj,
        &out_adj,
        &ext_is_dummy,
        &ext_height,
        &group_boundary_conflicts,
    );

    // Real nodes' `(x, y)` coordinates directly use aligned top-Y so card headers stay level.
    let mut positions: Vec<Vec2> = (0..n)
        .map(|i| {
            let x = BASE_X + layer_of[i] as f32 * COL_SPACING;
            Vec2::new(x, top_y[i])
        })
        .collect();

    // --- Stage 5b: Repel non-member nodes cleanly outside translucent loop/group frames ---
    repel_non_members_from_group_frames(&mut positions, heights, edges, groups);

    // --- Stage 6: Long-Chain Row Wrapping ---
    wrap_long_layer_bands(
        &mut positions,
        &layer_of,
        max_layer + 1,
        heights,
        edges,
        groups,
        has_visible,
    );
    // Re-verify group-frame non-overlap if row wrapping shifted any band.
    if !groups.is_empty() && max_layer + 1 >= WRAP_TRIGGER_LAYERS {
        repel_non_members_from_group_frames(&mut positions, heights, edges, groups);
    }

    positions
}

/// Pulls single-parent children of `if` / `choice` hubs (and their linear branch continuations)
/// directly to `layer[parent] + 1` so short branches stay visually adjacent to their branch hub
/// instead of drifting right toward a distant merge node.
fn tighten_branch_children(
    n: usize,
    dag_edges: &[DagEdge],
    is_branch_hub: &[bool],
    layer_of: &mut [usize],
) {
    let mut parents: Vec<Vec<usize>> = vec![Vec::new(); n];
    for e in dag_edges {
        if !e.reversed {
            parents[e.v].push(e.u);
        }
    }
    let mut on_branch_chain = is_branch_hub.to_vec();
    for _ in 0..n {
        let mut changed = false;
        for v in 0..n {
            if parents[v].len() != 1 {
                continue;
            }
            let u = parents[v][0];
            if !on_branch_chain[u] {
                continue;
            }
            on_branch_chain[v] = true;
            let desired = layer_of[u] + 1;
            if layer_of[v] > desired {
                layer_of[v] = desired;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
}

/// Ensures every non-member node stays strictly outside every loop/group frame's padded
/// bounding box during auto-layout (while leaving manual user dragging completely free).
fn repel_non_members_from_group_frames(
    positions: &mut [Vec2],
    heights: &[f32],
    edges: &[LocalEdge],
    groups: &[Vec<usize>],
) {
    if groups.is_empty() || positions.len() <= 1 {
        return;
    }
    let n = positions.len();
    let group_sets: Vec<BTreeSet<usize>> = groups
        .iter()
        .map(|g| g.iter().copied().collect())
        .collect();

    // Compute how many nested child groups each group encloses (matching rendered frame padding).
    let mut extra_nesting = vec![0usize; groups.len()];
    for i in 0..groups.len() {
        let mut nested = 0usize;
        for j in 0..groups.len() {
            if i != j
                && group_sets[j].len() < group_sets[i].len()
                && group_sets[j].is_subset(&group_sets[i])
            {
                nested += 1;
            }
        }
        extra_nesting[i] = nested;
    }

    // Identify non-member nodes reached directly via an outgoing exit edge from each group.
    let mut group_exits: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); groups.len()];
    for (gi, set) in group_sets.iter().enumerate() {
        for e in edges {
            if set.contains(&e.u) && !set.contains(&e.v) {
                group_exits[gi].insert(e.v);
            }
        }
    }

    for _iter in 0..6 {
        let mut moved = false;

        for (gi, members) in groups.iter().enumerate() {
            let mut min_x = f32::INFINITY;
            let mut max_x = f32::NEG_INFINITY;
            let mut min_y = f32::INFINITY;
            let mut max_y = f32::NEG_INFINITY;
            for &m in members {
                if m < n {
                    min_x = min_x.min(positions[m].x);
                    max_x = max_x.max(positions[m].x + GROUP_CARD_WIDTH);
                    min_y = min_y.min(positions[m].y);
                    max_y = max_y.max(positions[m].y + heights[m]);
                }
            }
            if !min_x.is_finite() {
                continue;
            }
            let nest = extra_nesting[gi] as f32;
            let gx_min = min_x - (GROUP_PAD_SIDE + nest * 12.0);
            let gx_max = max_x + (GROUP_PAD_SIDE + nest * 12.0);
            let gy_min = min_y - (GROUP_PAD_TOP + nest * 24.0);
            let gy_max = max_y + (GROUP_PAD_BOTTOM + nest * 12.0);
            let g_mid_y = (gy_min + gy_max) * 0.5;

            for v in 0..n {
                if group_sets[gi].contains(&v) {
                    continue;
                }
                let vx_min = positions[v].x;
                let vx_max = vx_min + GROUP_CARD_WIDTH;
                if vx_max <= gx_min || vx_min >= gx_max {
                    continue;
                }
                let v_top = positions[v].y;
                let v_bot = v_top + heights[v];
                if v_bot + ROW_GAP <= gy_min || v_top >= gy_max + ROW_GAP {
                    continue;
                }

                let v_mid_y = (v_top + v_bot) * 0.5;
                let push_up = !group_exits[gi].contains(&v) && v_mid_y < g_mid_y;
                let new_y = if push_up {
                    gy_min - ROW_GAP - heights[v]
                } else {
                    gy_max + ROW_GAP
                };
                if (new_y - positions[v].y).abs() > 0.25 {
                    positions[v].y = new_y;
                    moved = true;
                }
            }
        }

        // Resolve any card-card overlaps created within each X column after repulsion.
        let mut cols: BTreeMap<i32, Vec<usize>> = BTreeMap::new();
        for i in 0..n {
            let col_key = (positions[i].x / 20.0).round() as i32;
            cols.entry(col_key).or_default().push(i);
        }
        for nodes in cols.values_mut() {
            if nodes.len() <= 1 {
                continue;
            }
            nodes.sort_by(|&a, &b| {
                positions[a]
                    .y
                    .total_cmp(&positions[b].y)
                    .then_with(|| a.cmp(&b))
            });
            for idx in 1..nodes.len() {
                let prev = nodes[idx - 1];
                let curr = nodes[idx];
                let min_y = positions[prev].y + heights[prev] + ROW_GAP;
                if positions[curr].y + 0.25 < min_y {
                    positions[curr].y = min_y;
                    moved = true;
                }
            }
        }

        if !moved {
            break;
        }
    }
}

fn wrap_long_layer_bands(
    positions: &mut [Vec2],
    layer_of: &[usize],
    num_layers: usize,
    heights: &[f32],
    edges: &[LocalEdge],
    groups: &[Vec<usize>],
    has_visible: bool,
) {
    if num_layers < WRAP_TRIGGER_LAYERS {
        return;
    }

    // Count edges crossing each cut boundary `c` (between column `c` and `c + 1`),
    // and add a soft penalty for slicing through an active loop/group frame.
    let mut cut_count = vec![0usize; num_layers.saturating_sub(1)];
    for e in edges {
        if has_visible && !e.visible {
            continue;
        }
        let lo = layer_of[e.u].min(layer_of[e.v]);
        let hi = layer_of[e.u].max(layer_of[e.v]);
        for slot in &mut cut_count[lo..hi] {
            *slot += 1;
        }
    }
    for members in groups {
        let mut lo = usize::MAX;
        let mut hi = 0usize;
        for &m in members {
            lo = lo.min(layer_of[m]);
            hi = hi.max(layer_of[m]);
        }
        if lo < hi {
            for slot in &mut cut_count[lo..hi] {
                *slot += 2;
            }
        }
    }

    let mut bands: Vec<(usize, usize)> = Vec::new();
    let mut start = 0usize;
    while num_layers - start >= WRAP_TRIGGER_LAYERS {
        let remaining = num_layers - start;
        let desired_width = if remaining <= WRAP_MAX_COLS * 2 {
            remaining.div_ceil(2).clamp(WRAP_MIN_COLS, WRAP_MAX_COLS)
        } else {
            WRAP_IDEAL_COLS
        };
        let lo_c = (start + WRAP_MIN_COLS - 1).min(num_layers - 2);
        let ideal_c = (start + desired_width - 1).min(num_layers - 2);
        let hi_pref = (start + WRAP_MAX_COLS - 1).min(num_layers - 2);
        let hi_ext = (start + WRAP_SEARCH_MAX_COLS - 1).min(num_layers - 2);

        let mut best_c: Option<usize> = None;
        let mut best_score = (usize::MAX, usize::MAX);
        for c in lo_c..=hi_pref {
            let score = (cut_count[c], c.abs_diff(ideal_c));
            if score < best_score {
                best_score = score;
                best_c = Some(c);
            }
        }
        if best_score.0 > 2 && hi_ext > hi_pref {
            for c in (hi_pref + 1)..=hi_ext {
                let cuts = cut_count[c];
                if cuts <= 2 {
                    let score = (cuts, c.abs_diff(ideal_c));
                    if score < best_score {
                        best_score = score;
                        best_c = Some(c);
                    }
                }
            }
        }
        let Some(cut) = best_c else {
            break;
        };
        if num_layers - (cut + 1) <= 1 && remaining <= WRAP_MAX_COLS + 1 {
            break;
        }
        bands.push((start, cut));
        start = cut + 1;
    }
    bands.push((start, num_layers - 1));

    if bands.len() <= 1 {
        return;
    }

    let mut y_cursor = 0.0f32;
    for (band_start, band_end) in bands {
        let mut min_y = f32::INFINITY;
        for (i, &layer) in layer_of.iter().enumerate() {
            if layer >= band_start && layer <= band_end {
                min_y = min_y.min(positions[i].y);
            }
        }
        if !min_y.is_finite() {
            continue;
        }
        let mut max_bottom = y_cursor;
        for (i, &layer) in layer_of.iter().enumerate() {
            if layer >= band_start && layer <= band_end {
                let x = BASE_X + (layer - band_start) as f32 * COL_SPACING;
                let y = y_cursor + (positions[i].y - min_y);
                positions[i] = Vec2::new(x, y);
                max_bottom = max_bottom.max(y + heights[i]);
            }
        }
        y_cursor = max_bottom + WRAP_ROW_GAP;
    }
}

// =============================================================================
// Stage 1: Cycle Breaking (DFS Back-Edge Reversal)
// =============================================================================

fn break_cycles_dfs(n: usize, root: Option<usize>, edges: &[LocalEdge]) -> Vec<DagEdge> {
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut indeg = vec![0usize; n];
    for (ei, e) in edges.iter().enumerate() {
        adj[e.u].push(ei);
        indeg[e.v] += 1;
    }

    let mut state = vec![0u8; n]; // 0 = unvisited, 1 = on stack, 2 = finished
    let mut is_back_edge = vec![false; edges.len()];

    fn dfs(
        u: usize,
        edges: &[LocalEdge],
        adj: &[Vec<usize>],
        state: &mut [u8],
        is_back_edge: &mut [bool],
    ) {
        state[u] = 1;
        for &ei in &adj[u] {
            let v = edges[ei].v;
            match state[v] {
                0 => dfs(v, edges, adj, state, is_back_edge),
                1 => is_back_edge[ei] = true,
                _ => {}
            }
        }
        state[u] = 2;
    }

    if let Some(r) = root {
        dfs(r, edges, &adj, &mut state, &mut is_back_edge);
    }
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by_key(|&i| (indeg[i], i));
    for i in order {
        if state[i] == 0 {
            dfs(i, edges, &adj, &mut state, &mut is_back_edge);
        }
    }

    // Deduplicate parallel edges created when a 2-cycle back-edge is reversed.
    let mut seen: BTreeMap<(usize, usize), usize> = BTreeMap::new();
    let mut dag: Vec<DagEdge> = Vec::with_capacity(edges.len());
    for (ei, e) in edges.iter().enumerate() {
        let (u, v, reversed) = if is_back_edge[ei] {
            (e.v, e.u, true)
        } else {
            (e.u, e.v, false)
        };
        if u == v {
            continue;
        }
        if let Some(&existing_idx) = seen.get(&(u, v)) {
            dag[existing_idx].weight += e.weight;
            dag[existing_idx].visible |= e.visible && !reversed;
        } else {
            seen.insert((u, v), dag.len());
            dag.push(DagEdge {
                u,
                port_idx: e.port_idx,
                v,
                visible: e.visible,
                weight: e.weight,
                reversed,
            });
        }
    }
    dag
}

// =============================================================================
// Stage 2: Network Simplex Layer Assignment (Gansner et al., 1993, Section 2)
// =============================================================================

fn network_simplex_layers(n: usize, edges: &[DagEdge]) -> Vec<usize> {
    if n <= 1 || edges.is_empty() {
        return vec![0; n];
    }

    // 1. Initial feasible ranking via topological longest path (`rank[v] - rank[u] >= 1`).
    let mut indeg = vec![0usize; n];
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (ei, e) in edges.iter().enumerate() {
        adj[e.u].push(ei);
        indeg[e.v] += 1;
    }
    let mut q = VecDeque::new();
    for i in 0..n {
        if indeg[i] == 0 {
            q.push_back(i);
        }
    }
    let mut rank = vec![0i32; n];
    while let Some(u) = q.pop_front() {
        for &ei in &adj[u] {
            let v = edges[ei].v;
            if rank[v] < rank[u] + 1 {
                rank[v] = rank[u] + 1;
            }
            indeg[v] = indeg[v].saturating_sub(1);
            if indeg[v] == 0 {
                q.push_back(v);
            }
        }
    }

    // 2. Construct an initial tight spanning tree (`slack == 0` on every tree edge).
    let mut in_tree = vec![false; edges.len()];
    let mut node_in_tree = vec![false; n];
    node_in_tree[0] = true;
    let mut tree_node_count = 1usize;

    // Repeatedly expand maximal tight component, then shift tree ranks by min incident slack.
    let mut incident: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (ei, e) in edges.iter().enumerate() {
        incident[e.u].push(ei);
        incident[e.v].push(ei);
    }

    while tree_node_count < n {
        // BFS along tight edges (`rank[v] - rank[u] == 1`) from nodes already in the tree.
        let mut bfs = VecDeque::new();
        for (v, &inside) in node_in_tree.iter().enumerate() {
            if inside {
                bfs.push_back(v);
            }
        }
        while let Some(u) = bfs.pop_front() {
            for &ei in &incident[u] {
                let e = edges[ei];
                let other = if e.u == u { e.v } else { e.u };
                if !node_in_tree[other] && (rank[e.v] - rank[e.u]) == 1 {
                    node_in_tree[other] = true;
                    in_tree[ei] = true;
                    tree_node_count += 1;
                    bfs.push_back(other);
                }
            }
        }
        if tree_node_count >= n {
            break;
        }

        // Find minimum-slack edge crossing between tree and non-tree nodes.
        let mut best_ei = None;
        let mut best_slack = i32::MAX;
        for (ei, e) in edges.iter().enumerate() {
            if node_in_tree[e.u] != node_in_tree[e.v] {
                let slack = (rank[e.v] - rank[e.u]) - 1;
                if slack < best_slack {
                    best_slack = slack;
                    best_ei = Some(ei);
                }
            }
        }
        let Some(ei) = best_ei else {
            break;
        };
        let e = edges[ei];
        // If `e.u` is inside tree and `e.v` is outside, increase tree ranks by `best_slack`
        // so `rank[e.v] - (rank[e.u] + best_slack) == 1`; symmetrically decrease if `e.v` is inside.
        let delta = if node_in_tree[e.u] {
            best_slack
        } else {
            -best_slack
        };
        if delta != 0 {
            for (v, &inside) in node_in_tree.iter().enumerate() {
                if inside {
                    rank[v] += delta;
                }
            }
        }
        let added = if node_in_tree[e.u] { e.v } else { e.u };
        node_in_tree[added] = true;
        in_tree[ei] = true;
        tree_node_count += 1;
    }

    // 3. Simplex pivot iterations: replace negative cut-value tree edges with min-slack non-tree edges.
    let max_iters = (n * 4 + 32).min(512);
    for _ in 0..max_iters {
        let Some((leave_ei, tail_comp)) = find_negative_cut_edge(n, edges, &in_tree) else {
            break; // Optimal!
        };

        // `leave_ei` goes from `tail_comp` (true) -> head_comp (false).
        // Candidate entering edge must go from head_comp (false) -> tail_comp (true) with min slack.
        let mut best_enter: Option<usize> = None;
        let mut best_slack = i32::MAX;
        for (ei, e) in edges.iter().enumerate() {
            if in_tree[ei] {
                continue;
            }
            if !tail_comp[e.u] && tail_comp[e.v] {
                let slack = (rank[e.v] - rank[e.u]) - 1;
                if slack < best_slack {
                    best_slack = slack;
                    best_enter = Some(ei);
                }
            }
        }

        let Some(enter_ei) = best_enter else {
            break;
        };

        // Pivot: swap tree edges and tighten `enter_ei` by shifting `tail_comp` ranks down by `best_slack`.
        in_tree[leave_ei] = false;
        in_tree[enter_ei] = true;
        if best_slack > 0 {
            for (v, &in_tail) in tail_comp.iter().enumerate() {
                if in_tail {
                    rank[v] -= best_slack;
                }
            }
        }
    }

    // 4. Normalize minimum rank to 0.
    let min_r = rank.iter().copied().min().unwrap_or(0);
    rank.into_iter().map(|r| (r - min_r).max(0) as usize).collect()
}

/// Computes exact cut values for every tree edge and returns the tree edge with the most
/// negative cut value together with its tail-side vertex partition `tail_comp[v] == true`.
fn find_negative_cut_edge(
    n: usize,
    edges: &[DagEdge],
    in_tree: &[bool],
) -> Option<(usize, Vec<bool>)> {
    let mut tree_adj: Vec<Vec<(usize, usize)>> = vec![Vec::new(); n]; // (neighbor, edge_idx)
    for (ei, e) in edges.iter().enumerate() {
        if in_tree[ei] {
            tree_adj[e.u].push((e.v, ei));
            tree_adj[e.v].push((e.u, ei));
        }
    }

    // Root tree at 0 and compute DFS entry/exit timestamps (`tin`/`tout`) for O(1) subtree membership.
    let mut parent_edge: Vec<Option<usize>> = vec![None; n];
    let mut tin = vec![0usize; n];
    let mut tout = vec![0usize; n];
    let mut timer = 0usize;

    fn dfs_tree(
        u: usize,
        p: Option<usize>,
        tree_adj: &[Vec<(usize, usize)>],
        parent_edge: &mut [Option<usize>],
        tin: &mut [usize],
        tout: &mut [usize],
        timer: &mut usize,
    ) {
        tin[u] = *timer;
        *timer += 1;
        for &(v, ei) in &tree_adj[u] {
            if Some(v) == p {
                continue;
            }
            parent_edge[v] = Some(ei);
            dfs_tree(v, Some(u), tree_adj, parent_edge, tin, tout, timer);
        }
        tout[u] = *timer;
    }

    dfs_tree(0, None, &tree_adj, &mut parent_edge, &mut tin, &mut tout, &mut timer);

    // Evaluate cut value for each tree edge `(parent -> c)` in O(E) per edge? Even faster:
    // accumulate net out-degree per node (`sum(out_w) - sum(in_w)`), then sum over subtrees in O(V + E)!
    // Proof: For any cut `(S, V \ S)`, `sum_{v in S} (out_w(v) - in_w(v))` equals
    // `sum_{u in S, v not in S} w(u,v) - sum_{u not in S, v in S} w(u,v)` because internal
    // edges inside `S` cancel out (+w at tail, -w at head)!
    let mut net_out = vec![0i32; n];
    for e in edges {
        net_out[e.u] += e.weight;
        net_out[e.v] -= e.weight;
    }

    // Subtree sum of `net_out` via reverse tin order (bottom-up postorder).
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by_key(|&v| std::cmp::Reverse(tin[v]));
    let mut sub_net = net_out;
    for &v in &order {
        if let Some(ei) = parent_edge[v] {
            let e = edges[ei];
            let p = if e.u == v { e.v } else { e.u };
            sub_net[p] += sub_net[v];
        }
    }

    let mut worst: Option<(i32, usize, usize)> = None; // (cut_value, edge_idx, child_node)
    for c in 1..n {
        let Some(ei) = parent_edge[c] else {
            continue;
        };
        let e = edges[ei];
        // If `e.u == c` (tail is in child's subtree `S`), `sub_net[c]` is `out(S) - in(S)` = exact cut value!
        // If `e.v == c` (head is in child's subtree `S`), `e` goes from `V \ S` to `S`, so cut value is `-sub_net[c]`.
        let cut_val = if e.u == c { sub_net[c] } else { -sub_net[c] };
        if cut_val < 0 && worst.is_none_or(|(best_cv, _, _)| cut_val < best_cv) {
            worst = Some((cut_val, ei, c));
        }
    }

    let (_, leave_ei, child) = worst?;
    let e = edges[leave_ei];
    let child_is_tail = e.u == child;
    let c_in = tin[child];
    let c_out = tout[child];
    let tail_comp: Vec<bool> = (0..n)
        .map(|v| {
            let in_child_sub = tin[v] >= c_in && tin[v] < c_out;
            if child_is_tail {
                in_child_sub
            } else {
                !in_child_sub
            }
        })
        .collect();
    Some((leave_ei, tail_comp))
}

// =============================================================================
// Stage 4: Port-Aware Barycenter + Adjacent-Swap Crossing Minimization
// =============================================================================

fn minimize_crossings(
    layers: &mut Vec<Vec<usize>>,
    in_adj: &[Vec<(usize, usize, bool)>],
    out_adj: &[Vec<(usize, usize, bool)>],
    port_counts: &[usize],
) {
    let max_layer = layers.len().saturating_sub(1);
    if max_layer == 0 {
        return;
    }

    let ext_n = port_counts.len();
    let compute_pos = |ls: &[Vec<usize>]| -> Vec<usize> {
        let mut pos = vec![0usize; ext_n];
        for layer in ls {
            for (r, &v) in layer.iter().enumerate() {
                pos[v] = r;
            }
        }
        pos
    };

    let count_bilayer_crossings = |ls: &[Vec<usize>], left_col: usize| -> usize {
        let pos = compute_pos(ls);
        let mut pairs: Vec<(f32, usize)> = Vec::new();
        for &u in &ls[left_col] {
            let pc = port_counts[u].max(1) as f32;
            for &(v, p_idx, _) in &out_adj[u] {
                let src_key = pos[u] as f32 + (p_idx as f32 + 0.5) / pc;
                pairs.push((src_key, pos[v]));
            }
        }
        pairs.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        // Count inversions in `pairs[..].1`.
        let mut crossings = 0usize;
        for i in 0..pairs.len() {
            for j in (i + 1)..pairs.len() {
                if pairs[i].0 < pairs[j].0 && pairs[i].1 > pairs[j].1 {
                    crossings += 1;
                }
            }
        }
        crossings
    };

    let total_crossings = |ls: &[Vec<usize>]| -> usize {
        (0..max_layer).map(|c| count_bilayer_crossings(ls, c)).sum()
    };

    let local_crossings_around = |ls: &[Vec<usize>], c: usize| -> usize {
        let mut sum = 0usize;
        if c > 0 {
            sum += count_bilayer_crossings(ls, c - 1);
        }
        if c < max_layer {
            sum += count_bilayer_crossings(ls, c);
        }
        sum
    };

    let mut best_layers = layers.clone();
    let mut best_crossings = total_crossings(layers);
    if best_crossings == 0 {
        return;
    }

    for pass in 0..8 {
        if pass % 2 == 0 {
            // Forward sweep (left -> right)
            for c in 1..=max_layer {
                if layers[c].len() <= 1 {
                    continue;
                }
                let pos = compute_pos(layers);
                let mut keyed: Vec<(f32, usize, usize)> = layers[c]
                    .iter()
                    .enumerate()
                    .map(|(orig, &v)| {
                        let mut sum = 0.0f32;
                        let mut cnt = 0usize;
                        for &(u, p_idx, _) in &in_adj[v] {
                            let pc = port_counts[u].max(1) as f32;
                            sum += pos[u] as f32 + (p_idx as f32 + 0.5) / pc;
                            cnt += 1;
                        }
                        let key = if cnt > 0 {
                            sum / cnt as f32
                        } else {
                            orig as f32
                        };
                        (key, orig, v)
                    })
                    .collect();
                keyed.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
                layers[c] = keyed.into_iter().map(|(_, _, v)| v).collect();

                // Adjacent-swap transpose refinement.
                if layers[c].len() <= 48 {
                    let mut improved = true;
                    let mut guard = 0usize;
                    while improved && guard < 12 {
                        improved = false;
                        guard += 1;
                        for i in 0..(layers[c].len() - 1) {
                            let before = local_crossings_around(layers, c);
                            if before == 0 {
                                break;
                            }
                            layers[c].swap(i, i + 1);
                            let after = local_crossings_around(layers, c);
                            if after < before {
                                improved = true;
                            } else {
                                layers[c].swap(i, i + 1);
                            }
                        }
                    }
                }
            }
        } else {
            // Backward sweep (right -> left)
            for c in (0..max_layer).rev() {
                if layers[c].len() <= 1 {
                    continue;
                }
                let pos = compute_pos(layers);
                let mut keyed: Vec<(f32, usize, usize)> = layers[c]
                    .iter()
                    .enumerate()
                    .map(|(orig, &u)| {
                        let mut sum = 0.0f32;
                        let mut cnt = 0usize;
                        let pc = port_counts[u].max(1) as f32;
                        for &(v, p_idx, _) in &out_adj[u] {
                            let port_bias = (p_idx as f32 + 0.5) / pc - 0.5;
                            sum += pos[v] as f32 - port_bias * 0.25;
                            cnt += 1;
                        }
                        let key = if cnt > 0 {
                            sum / cnt as f32
                        } else {
                            orig as f32
                        };
                        (key, orig, u)
                    })
                    .collect();
                keyed.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
                layers[c] = keyed.into_iter().map(|(_, _, u)| u).collect();

                if layers[c].len() <= 48 {
                    let mut improved = true;
                    let mut guard = 0usize;
                    while improved && guard < 12 {
                        improved = false;
                        guard += 1;
                        for i in 0..(layers[c].len() - 1) {
                            let before = local_crossings_around(layers, c);
                            if before == 0 {
                                break;
                            }
                            layers[c].swap(i, i + 1);
                            let after = local_crossings_around(layers, c);
                            if after < before {
                                improved = true;
                            } else {
                                layers[c].swap(i, i + 1);
                            }
                        }
                    }
                }
            }
        }

        let cur = total_crossings(layers);
        if cur < best_crossings {
            best_crossings = cur;
            best_layers = layers.clone();
            if best_crossings == 0 {
                break;
            }
        }
    }

    *layers = best_layers;
}

// =============================================================================
// Stage 5: Brandes–Köpf (2001) Four-Quadrant Balanced Vertical Alignment
// =============================================================================

fn brandes_kopf_vertical_placement(
    ext_n: usize,
    layers: &[Vec<usize>],
    in_adj: &[Vec<(usize, usize, bool)>],
    out_adj: &[Vec<(usize, usize, bool)>],
    is_dummy: &[bool],
    heights: &[f32],
    extra_conflicts: &BTreeSet<(usize, usize)>,
) -> Vec<f32> {
    let num_layers = layers.len();
    let mut pos = vec![0usize; ext_n];
    for layer in layers {
        for (idx, &v) in layer.iter().enumerate() {
            pos[v] = idx;
        }
    }

    // Step 1: Mark Type-1 conflicts (non-inner edges crossing inner dummy-to-dummy segments)
    // merged with cross-group-boundary exclusions so loop headers stay aligned with loop bodies.
    let mut conflicts = mark_type1_conflicts(layers, in_adj, is_dummy, &pos);
    conflicts.extend(extra_conflicts.iter().copied());

    // Step 2: Compute 4 quadrant-biased layouts: (left_to_right, top_to_bottom).
    let mut candidates: [Vec<f32>; 4] = [
        bk_quadrant_pass(ext_n, layers, in_adj, out_adj, heights, &pos, &conflicts, true, true),
        bk_quadrant_pass(ext_n, layers, in_adj, out_adj, heights, &pos, &conflicts, true, false),
        bk_quadrant_pass(ext_n, layers, in_adj, out_adj, heights, &pos, &conflicts, false, true),
        bk_quadrant_pass(ext_n, layers, in_adj, out_adj, heights, &pos, &conflicts, false, false),
    ];

    // Step 3: Balance — align the 4 layouts to the narrowest one and take the median average.
    let mut bounds: [(f32, f32); 4] = [(0.0, 0.0); 4];
    let mut narrowest_idx = 0usize;
    let mut narrowest_span = f32::INFINITY;
    for (k, ys) in candidates.iter().enumerate() {
        let mut lo = f32::INFINITY;
        let mut hi = f32::NEG_INFINITY;
        for v in 0..ext_n {
            lo = lo.min(ys[v]);
            hi = hi.max(ys[v] + heights[v]);
        }
        bounds[k] = (lo, hi);
        let span = hi - lo;
        if span < narrowest_span {
            narrowest_span = span;
            narrowest_idx = k;
        }
    }
    let (ref_min, ref_max) = bounds[narrowest_idx];
    for (k, ys) in candidates.iter_mut().enumerate() {
        let is_top_biased = k % 2 == 0;
        let shift = if is_top_biased {
            ref_min - bounds[k].0
        } else {
            ref_max - bounds[k].1
        };
        for y in ys.iter_mut() {
            *y += shift;
        }
    }

    let mut final_y = vec![0.0f32; ext_n];
    for v in 0..ext_n {
        let mut vals = [
            candidates[0][v],
            candidates[1][v],
            candidates[2][v],
            candidates[3][v],
        ];
        vals.sort_by(|a, b| a.total_cmp(b));
        final_y[v] = (vals[1] + vals[2]) * 0.5;
    }

    // Step 4: Final variable-height non-overlap safety guarantee per column.
    for c in 0..num_layers {
        let layer = &layers[c];
        for i in 1..layer.len() {
            let prev = layer[i - 1];
            let curr = layer[i];
            let min_dist = heights[prev] + ROW_GAP;
            if final_y[curr] < final_y[prev] + min_dist {
                final_y[curr] = final_y[prev] + min_dist;
            }
        }
    }

    final_y
}

/// Brandes–Köpf (2001) Algorithm 1: marks non-inner edges that cross an inner segment
/// (an edge connecting two virtual dummy nodes).
fn mark_type1_conflicts(
    layers: &[Vec<usize>],
    in_adj: &[Vec<(usize, usize, bool)>],
    is_dummy: &[bool],
    pos: &[usize],
) -> BTreeSet<(usize, usize)> {
    let mut conflicts = BTreeSet::new();
    if layers.len() < 4 {
        return conflicts;
    }

    for i in 1..(layers.len() - 2) {
        let mut k0 = 0usize;
        let mut l = 0usize;
        let next_layer = &layers[i + 1];
        for l1 in 0..next_layer.len() {
            let v = next_layer[l1];
            let inner_parent = if is_dummy[v] {
                in_adj[v]
                    .iter()
                    .find(|&&(u, _, inner)| inner && is_dummy[u])
                    .map(|&(u, _, _)| u)
            } else {
                None
            };
            if l1 == next_layer.len() - 1 || inner_parent.is_some() {
                let k1 = inner_parent
                    .map(|u| pos[u])
                    .unwrap_or_else(|| layers[i].len().saturating_sub(1));
                while l <= l1 {
                    let w = next_layer[l];
                    for &(u, _, inner) in &in_adj[w] {
                        if !inner && (pos[u] < k0 || pos[u] > k1) {
                            conflicts.insert((u, w));
                        }
                    }
                    l += 1;
                }
                k0 = k1;
            }
        }
    }
    conflicts
}

#[allow(clippy::too_many_arguments)]
fn bk_quadrant_pass(
    ext_n: usize,
    layers: &[Vec<usize>],
    in_adj: &[Vec<(usize, usize, bool)>],
    out_adj: &[Vec<(usize, usize, bool)>],
    heights: &[f32],
    pos: &[usize],
    conflicts: &BTreeSet<(usize, usize)>,
    left_to_right: bool,
    top_to_bottom: bool,
) -> Vec<f32> {
    let num_layers = layers.len();

    // Build oriented layer view for this quadrant.
    let col_order: Vec<usize> = if left_to_right {
        (0..num_layers).collect()
    } else {
        (0..num_layers).rev().collect()
    };

    // Map each node to its oriented index within its column (`0..col.len()`).
    let mut oriented_layers: Vec<Vec<usize>> = Vec::with_capacity(num_layers);
    let mut oriented_pos = vec![0usize; ext_n];
    let mut node_col = vec![0usize; ext_n];
    for (oc, &orig_c) in col_order.iter().enumerate() {
        let mut col = layers[orig_c].clone();
        if !top_to_bottom {
            col.reverse();
        }
        for (r, &v) in col.iter().enumerate() {
            oriented_pos[v] = r;
            node_col[v] = oc;
        }
        oriented_layers.push(col);
    }

    // Brandes–Köpf Algorithm 2: Alignment.
    let mut root: Vec<usize> = (0..ext_n).collect();
    let mut align: Vec<usize> = (0..ext_n).collect();

    for oc in 1..num_layers {
        let mut r_limit: isize = -1;
        for &v in &oriented_layers[oc] {
            let mut neighbors: Vec<usize> = if left_to_right {
                in_adj[v].iter().map(|&(u, _, _)| u).collect()
            } else {
                out_adj[v].iter().map(|&(w, _, _)| w).collect()
            };
            if neighbors.is_empty() {
                continue;
            }
            neighbors.sort_by_key(|&u| oriented_pos[u]);
            let d = neighbors.len();
            let medians: Vec<usize> = if d % 2 == 1 {
                vec![neighbors[d / 2]]
            } else {
                vec![neighbors[d / 2 - 1], neighbors[d / 2]]
            };

            for m in medians {
                if align[v] == v {
                    let edge_key = if left_to_right { (m, v) } else { (v, m) };
                    let m_pos = oriented_pos[m] as isize;
                    if !conflicts.contains(&edge_key) && r_limit < m_pos {
                        align[m] = v;
                        root[v] = root[m];
                        align[v] = root[v];
                        r_limit = m_pos;
                    }
                }
            }
        }
    }

    // Brandes–Köpf Algorithm 3: Compaction (adapted for variable node heights).
    let mut sink: Vec<usize> = (0..ext_n).collect();
    let mut shift = vec![f32::INFINITY; ext_n];
    let mut y: Vec<Option<f32>> = vec![None; ext_n];

    #[allow(clippy::too_many_arguments)]
    fn place_block(
        v: usize,
        oriented_layers: &[Vec<usize>],
        oriented_pos: &[usize],
        node_col: &[usize],
        root: &[usize],
        align: &[usize],
        heights: &[f32],
        top_to_bottom: bool,
        sink: &mut [usize],
        shift: &mut [f32],
        y: &mut [Option<f32>],
    ) {
        if y[v].is_some() {
            return;
        }
        y[v] = Some(0.0);
        let mut w = v;
        loop {
            let p = oriented_pos[w];
            if p > 0 {
                let pred = oriented_layers[node_col[w]][p - 1];
                let u = root[pred];
                place_block(
                    u,
                    oriented_layers,
                    oriented_pos,
                    node_col,
                    root,
                    align,
                    heights,
                    top_to_bottom,
                    sink,
                    shift,
                    y,
                );
                if sink[v] == v {
                    sink[v] = sink[u];
                }
                // Top-Y separation:
                // - top_to_bottom: `pred` is above `w`, so `top(w) >= top(pred) + h(pred) + ROW_GAP`.
                // - bottom_to_top: `pred` is below `w` in flipped `-top` coords, so `-top(w) >= -top(pred) + h(w) + ROW_GAP`.
                let sep = if top_to_bottom {
                    heights[pred] + ROW_GAP
                } else {
                    heights[w] + ROW_GAP
                };
                let y_u = y[u].unwrap_or(0.0);
                let y_v = y[v].unwrap_or(0.0);
                if sink[v] != sink[u] {
                    shift[sink[u]] = shift[sink[u]].min(y_v - y_u - sep);
                } else {
                    y[v] = Some(y_v.max(y_u + sep));
                }
            }
            w = align[w];
            if w == v {
                break;
            }
        }
    }

    for v in 0..ext_n {
        if root[v] == v {
            place_block(
                v,
                &oriented_layers,
                &oriented_pos,
                &node_col,
                &root,
                &align,
                heights,
                top_to_bottom,
                &mut sink,
                &mut shift,
                &mut y,
            );
        }
    }

    let mut out = vec![0.0f32; ext_n];
    for v in 0..ext_n {
        let rv = root[v];
        let mut val = y[rv].unwrap_or(0.0);
        let s = shift[sink[rv]];
        if s.is_finite() {
            val += s;
        }
        // Flip coordinate sign back when sweeping bottom-to-top so Y always grows downward.
        out[v] = if top_to_bottom { val } else { -val };
    }
    let _ = pos;
    out
}

fn estimate_node_height(node: &GraphNodeData) -> f32 {
    let wire_ports = node
        .outgoing_ports
        .iter()
        .filter(|p| !p.is_entry_target && (!p.is_call || p.is_sequence_chain))
        .count();
    let collapsed_badges = node
        .outgoing_ports
        .len()
        .saturating_sub(wire_ports)
        .min(7);
    let visible_ports = wire_ports + collapsed_badges;
    match &node.kind {
        GraphNodeKind::Script { .. } => 78.0 + visible_ports as f32 * 40.0,
        GraphNodeKind::Folder { scripts, .. } => {
            let preview_rows = scripts.len().min(6) + usize::from(scripts.len() > 6);
            78.0 + preview_rows as f32 * 30.0 + visible_ports as f32 * 40.0
        }
        GraphNodeKind::Block {
            preview_lines,
            statement_count,
            ..
        } => {
            let total_rows = (*statement_count).max(preview_lines.len());
            let visible_rows = total_rows.min(5) + usize::from(total_rows > 5);
            82.0 + visible_rows as f32 * 20.0 + visible_ports as f32 * 38.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::graph::{GraphEdge, GraphPortData};

    fn make_node(id: &str, ports: &[(&str, usize)]) -> GraphNodeData {
        GraphNodeData {
            id: id.to_string(),
            title: id.to_string(),
            description: String::new(),
            kind: GraphNodeKind::Script {
                path: id.to_string(),
            },
            position: Vec2::ZERO,
            outgoing_ports: ports
                .iter()
                .map(|&(target, p_idx)| GraphPortData {
                    port_index: p_idx,
                    source_script: id.to_string(),
                    source_line: 0,
                    target_script: target.to_string(),
                    target_node_id: target.to_string(),
                    target_label: target.to_string(),
                    condition_summary: None,
                    via_calls: Vec::new(),
                    is_call: false,
                    is_unconnected: false,
                    is_sequence_chain: false,
                    conditional: false,
                    is_entry_target: false,
                })
                .collect(),
            task_chips: Vec::new(),
        }
    }

    fn make_graph(nodes: Vec<GraphNodeData>) -> StoryGraph {
        let mut edges = Vec::new();
        let mut script_to_node = BTreeMap::new();
        for node in &nodes {
            script_to_node.insert(node.id.clone(), node.id.clone());
            for port in &node.outgoing_ports {
                edges.push(GraphEdge {
                    id: edges.len(),
                    source_node_id: node.id.clone(),
                    source_port_index: port.port_index,
                    target_node_id: port.target_node_id.clone(),
                    target_script: port.target_script.clone(),
                    conditional: port.conditional,
                    is_call: port.is_call,
                    is_sequence_chain: port.is_sequence_chain,
                });
            }
        }
        StoryGraph {
            nodes,
            edges,
            script_to_node,
            groups: Vec::new(),
            cross_block_tasks: Vec::new(),
        }
    }

    #[test]
    fn network_simplex_minimizes_total_edge_span_versus_longest_path() {
        // Chain: a -> b -> c -> d -> e, plus side branch `x -> e` (weight 10? even unit weight:
        // LongestPath places `x` at layer 0 (span 4), while Network Simplex pulls `x` to layer 3 (span 1)!).
        let edges = vec![
            DagEdge { u: 0, port_idx: 0, v: 1, visible: true, weight: 1, reversed: false },
            DagEdge { u: 1, port_idx: 0, v: 2, visible: true, weight: 1, reversed: false },
            DagEdge { u: 2, port_idx: 0, v: 3, visible: true, weight: 1, reversed: false },
            DagEdge { u: 3, port_idx: 0, v: 4, visible: true, weight: 1, reversed: false },
            DagEdge { u: 5, port_idx: 0, v: 4, visible: true, weight: 1, reversed: false },
        ];
        let layers = network_simplex_layers(6, &edges);
        assert_eq!(layers[0], 0);
        assert_eq!(layers[4], 4);
        assert_eq!(
            layers[5], 3,
            "Network Simplex should pull `x` right next to `e` (layer 3, span 1) instead of leaving it at layer 0 (span 4): {layers:?}"
        );
    }

    #[test]
    fn brandes_kopf_aligns_main_chain_straight_and_packs_disconnected_singletons() {
        let mut graph = make_graph(vec![
            make_node("start", &[("mid", 0), ("side", 1)]),
            make_node("mid", &[("end", 0)]),
            make_node("side", &[("end", 0)]),
            make_node("end", &[]),
            make_node("orphan_1", &[]),
            make_node("orphan_2", &[]),
        ]);
        compute_layered_layout(&mut graph, "start");

        let p_start = graph.node("start").unwrap().position;
        let p_mid = graph.node("mid").unwrap().position;
        let p_side = graph.node("side").unwrap().position;
        let p_end = graph.node("end").unwrap().position;
        let p_o1 = graph.node("orphan_1").unwrap().position;
        let p_o2 = graph.node("orphan_2").unwrap().position;

        // Left-to-right monotonic layers.
        assert!(p_start.x < p_mid.x && p_mid.x < p_end.x);
        // `mid` (port 0) stays above `side` (port 1) with no overlap.
        assert!(p_mid.y < p_side.y);
        // Disconnected singletons pack cleanly below the main component (not far to the right!).
        assert!(p_o1.y > p_side.y);
        assert_eq!(p_o1.x, BASE_X);
        assert_eq!(p_o1.y, p_o2.y);
    }

    #[test]
    fn long_edge_dummy_nodes_and_cycles_never_overlap_or_hang() {
        // Long edge `a -> d` spanning 3 columns alongside `a -> b -> c -> d` + back-edge `d -> a`.
        let mut graph = make_graph(vec![
            make_node("a", &[("b", 0), ("d", 1)]),
            make_node("b", &[("c", 0)]),
            make_node("c", &[("d", 0)]),
            make_node("d", &[("a", 0)]),
        ]);
        compute_layered_layout(&mut graph, "a");

        let pa = graph.node("a").unwrap().position;
        let pb = graph.node("b").unwrap().position;
        let pc = graph.node("c").unwrap().position;
        let pd = graph.node("d").unwrap().position;
        assert!(pa.x < pb.x && pb.x < pc.x && pc.x < pd.x);
        assert!(pa.x.is_finite() && pd.y.is_finite());
    }

    #[test]
    fn brandes_kopf_keeps_linear_chain_perfectly_horizontal_and_untangles_crossings() {
        // 1. Pure 6-node chain must align on an exact straight horizontal line.
        let mut chain = make_graph(vec![
            make_node("n0", &[("n1", 0)]),
            make_node("n1", &[("n2", 0)]),
            make_node("n2", &[("n3", 0)]),
            make_node("n3", &[("n4", 0)]),
            make_node("n4", &[("n5", 0)]),
            make_node("n5", &[]),
        ]);
        compute_layered_layout(&mut chain, "n0");
        let y0 = chain.node("n0").unwrap().position.y;
        for i in 1..=5 {
            let yi = chain.node(&format!("n{i}")).unwrap().position.y;
            assert!(
                (yi - y0).abs() < 1e-3,
                "linear chain drifted vertically at n{i}: y0={y0}, yi={yi}"
            );
        }

        // 2. Inverted bipartite fan-out must untangle to 0 crossings with zero card overlap.
        let mut bip = make_graph(vec![
            make_node("root", &[("top_src", 0), ("bot_src", 1)]),
            make_node("bot_src", &[("bot_dst", 0)]),
            make_node("top_src", &[("top_dst", 0)]),
            make_node("bot_dst", &[]),
            make_node("top_dst", &[]),
        ]);
        compute_layered_layout(&mut bip, "root");
        let p_ts = bip.node("top_src").unwrap().position;
        let p_bs = bip.node("bot_src").unwrap().position;
        let p_td = bip.node("top_dst").unwrap().position;
        let p_bd = bip.node("bot_dst").unwrap().position;
        assert!(p_ts.y < p_bs.y, "port 0 target should be above port 1 target");
        assert!(p_td.y < p_bd.y, "destinations must match source order (0 crossings)");
        assert!(
            p_ts.y + estimate_node_height(bip.node("top_src").unwrap()) + ROW_GAP <= p_bs.y + 0.5,
            "adjacent cards in same column must never overlap"
        );
    }

    #[test]
    fn dummy_nodes_reserve_corridor_for_long_edges_without_card_overlap() {
        let mut graph = make_graph(vec![
            make_node("a", &[("b1", 0), ("d", 1), ("b2", 2)]),
            make_node("b1", &[("c1", 0)]),
            make_node("b2", &[("c2", 0)]),
            make_node("c1", &[("d", 0)]),
            make_node("c2", &[("d", 0)]),
            make_node("d", &[]),
        ]);
        compute_layered_layout(&mut graph, "a");

        let b1 = graph.node("b1").unwrap();
        let b2 = graph.node("b2").unwrap();
        // Because port 1 (`a -> d`) inserts a dummy node between `b1` (port 0) and `b2` (port 2),
        // the vertical gap between `b1` and `b2` must be larger than a bare `ROW_GAP` to leave
        // a clean corridor for the long wire `a -> d`!
        let gap_b = b2.position.y - (b1.position.y + estimate_node_height(b1));
        assert!(
            gap_b >= ROW_GAP + DUMMY_HEIGHT,
            "expected dummy corridor between b1 and b2 (>= {}), got {}",
            ROW_GAP + DUMMY_HEIGHT,
            gap_b
        );
    }

    #[test]
    fn long_linear_chain_wraps_into_balanced_rows_without_overlap() {
        let nodes: Vec<GraphNodeData> = (0..16)
            .map(|i| {
                let id = format!("s{i:02}");
                if i < 15 {
                    let next = format!("s{:02}", i + 1);
                    let mut n = make_node(&id, &[]);
                    n.outgoing_ports.push(GraphPortData {
                        port_index: 0,
                        source_script: id.clone(),
                        source_line: 0,
                        target_script: next.clone(),
                        target_node_id: next.clone(),
                        target_label: next,
                        condition_summary: None,
                        via_calls: Vec::new(),
                        is_call: false,
                        is_unconnected: false,
                        is_sequence_chain: false,
                        conditional: false,
                        is_entry_target: false,
                    });
                    n
                } else {
                    make_node(&id, &[])
                }
            })
            .collect();
        let mut graph = make_graph(nodes);
        compute_layered_layout(&mut graph, "s00");

        let p0 = graph.node("s00").unwrap().position;
        let p7 = graph.node("s07").unwrap().position;
        let p8 = graph.node("s08").unwrap().position;
        let p15 = graph.node("s15").unwrap().position;

        // 16-node chain wraps into two balanced 8-node rows: s00..s07 and s08..s15.
        assert_eq!(p0.x, BASE_X);
        assert!((p0.y - p7.y).abs() < 1e-3);
        assert_eq!(p8.x, BASE_X, "second wrapped row should restart at BASE_X");
        assert!(
            p8.y >= p0.y + estimate_node_height(graph.node("s00").unwrap()) + WRAP_ROW_GAP - 0.5,
            "second row should clear first row by WRAP_ROW_GAP"
        );
        assert!((p8.y - p15.y).abs() < 1e-3);
    }

    #[test]
    fn system_style_while_frame_repels_non_members_and_if_children_stay_adjacent() {
        let src = r#"
log("start")
if !migrated {
    if flag {
        var found = false
        var slot = 1
        while !found && slot <= 180 {
            found = check(slot)
            if !found && slot <= 12 { found = check_auto(slot) }
            slot += 1
        }
        if found { write_chapter(1) }
    }
    write_migrated(true)
}
write_cg(true)
while true {
    let action = open_title()
    if action == "newGame" {
        story.goto("entry.hks")
    }
}
"#;
        let cfg = crate::model::graph::build_script_cfg_graph(
            "system.hks",
            src,
            false,
            &BTreeMap::new(),
        );
        assert!(cfg.groups.len() >= 2, "expected 2 while loop frames");

        // 1. Every non-member node must lie strictly outside every loop frame's padded AABB.
        for group in &cfg.groups {
            let mut min_x = f32::INFINITY;
            let mut max_x = f32::NEG_INFINITY;
            let mut min_y = f32::INFINITY;
            let mut max_y = f32::NEG_INFINITY;
            for id in &group.member_node_ids {
                let node = cfg.node(id).unwrap();
                let h = estimate_node_height(node);
                min_x = min_x.min(node.position.x);
                max_x = max_x.max(node.position.x + GROUP_CARD_WIDTH);
                min_y = min_y.min(node.position.y);
                max_y = max_y.max(node.position.y + h);
            }
            let gx_min = min_x - GROUP_PAD_SIDE;
            let gx_max = max_x + GROUP_PAD_SIDE;
            let gy_min = min_y - GROUP_PAD_TOP;
            let gy_max = max_y + GROUP_PAD_BOTTOM;

            for node in &cfg.nodes {
                if group.member_node_ids.contains(&node.id) {
                    continue;
                }
                let vx_min = node.position.x;
                let vx_max = vx_min + GROUP_CARD_WIDTH;
                if vx_max <= gx_min || vx_min >= gx_max {
                    continue;
                }
                let v_top = node.position.y;
                let v_bot = v_top + estimate_node_height(node);
                let clears_above = v_bot <= gy_min - ROW_GAP + 1.0;
                let clears_below = v_top >= gy_max + ROW_GAP - 1.0;
                assert!(
                    clears_above || clears_below,
                    "non-member {} ({:?}..{}) intrudes into loop frame '{}' (y: {}..{})",
                    node.title,
                    node.position,
                    v_bot,
                    group.title,
                    gy_min,
                    gy_max
                );
            }
        }

        // 2. Short `if` branch child stays directly adjacent (`col(if) + 1`), not drifted far right.
        let branch_src = r#"
if cond {
    "A": "Short branch"
} else {
    "A": "Long 1"
    if sub1 {
        "A": "Long 2"
    }
    if sub2 {
        "A": "Long 3"
    }
}
"A": "Merge"
"#;
        let bcfg = crate::model::graph::build_script_cfg_graph(
            "branch.hks",
            branch_src,
            true,
            &BTreeMap::new(),
        );
        let if_node = bcfg
            .nodes
            .iter()
            .find(|n| matches!(n.kind, GraphNodeKind::Block { block_kind: BasicBlockKind::Branch, .. }))
            .expect("root if block");
        for port in &if_node.outgoing_ports {
            let child = bcfg.node(&port.target_node_id).unwrap();
            assert!(
                (child.position.x - (if_node.position.x + COL_SPACING)).abs() < 1.0,
                "branch child {} should sit directly adjacent to {} (x={} vs {})",
                child.title,
                if_node.title,
                child.position.x,
                if_node.position.x + COL_SPACING
            );
        }
    }
}
