use super::ToolError;
mod window;
use hiraku_hdp::dependencies::{DEPENDENCY_VERSION, DependencyManifest};
use hiraku_script::{
    BinaryOp, Block, Expr, ExprKind, IfLetClause, Pattern, Stmt, TypeExprKind, WhenPattern,
    ast::ModuleAnchor,
    hson::{self, HsonValue},
    project::canonical_module_name,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
struct CharacterAssets {
    all: BTreeSet<String>,
    parts: BTreeMap<String, BTreeSet<String>>,
    expressions: BTreeMap<String, BTreeSet<String>>,
    basis: BTreeSet<String>,
    motions: BTreeMap<String, BTreeSet<String>>,
}

impl CharacterAssets {
    fn pose_images(&self, pose: &str) -> BTreeSet<String> {
        if let Some(images) = self.expressions.get(pose) {
            let mut resolved = self.basis.clone();
            resolved.extend(images.iter().cloned());
            resolved
        } else {
            self.all.clone()
        }
    }

    fn default_images(&self) -> BTreeSet<String> {
        if !self.basis.is_empty() {
            self.basis.clone()
        } else {
            self.all.clone()
        }
    }

    fn motion_images(&self, motion: &str) -> BTreeSet<String> {
        self.motions.get(motion).cloned().unwrap_or_default()
    }
}

fn resolve_character_expression(
    name: &str,
    parts: &BTreeMap<String, BTreeSet<String>>,
    raw_expressions: &BTreeMap<String, (Vec<String>, Vec<String>)>,
    visiting: &mut BTreeSet<String>,
    out: &mut BTreeSet<String>,
) {
    if !visiting.insert(name.to_owned()) {
        return;
    }
    if let Some((expr_parts, nested)) = raw_expressions.get(name) {
        for part_id in expr_parts {
            if let Some(images) = parts.get(part_id) {
                out.extend(images.iter().cloned());
            }
        }
        for child in nested {
            resolve_character_expression(child, parts, raw_expressions, visiting, out);
        }
    }
    visiting.remove(name);
}

#[derive(Default)]
struct ModuleContext {
    caller_mod: Option<String>,
    all_modules: BTreeSet<String>,
    mod_aliases: BTreeMap<String, String>,
    sym_aliases: BTreeMap<String, String>,
    actor_bindings: BTreeMap<String, String>,
}

impl ModuleContext {
    fn from_program(
        caller_mod: Option<String>,
        all_modules: BTreeSet<String>,
        program: &hiraku_script::Program,
    ) -> Self {
        let mut ctx = Self {
            caller_mod,
            all_modules,
            mod_aliases: BTreeMap::new(),
            sym_aliases: BTreeMap::new(),
            actor_bindings: BTreeMap::new(),
        };
        ctx.collect_bindings(&program.statements);
        ctx
    }

    fn resolve_actor_binding(&self, expr: &Expr) -> Option<String> {
        match &expr.kind {
            ExprKind::Ident(ident) => {
                if let Some(qual) = self.sym_aliases.get(ident)
                    && let Some(actor) = self.actor_bindings.get(qual)
                {
                    return Some(actor.clone());
                }
                self.actor_bindings.get(ident).cloned()
            }
            ExprKind::Member { .. } => {
                let (m, member) = self.resolve_member_target(expr)?;
                self.actor_bindings.get(&format!("{m}::{member}")).cloned()
            }
            _ => None,
        }
    }

    fn collect_bindings(&mut self, stmts: &[Stmt]) {
        for stmt in stmts {
            match stmt {
                Stmt::Let { name, value, .. } => {
                    if let Some(target_mod) = self.resolve_module_expr(value) {
                        self.mod_aliases.insert(name.clone(), target_mod);
                    }
                }
                Stmt::LetDestructure { names, value, .. } => {
                    if let Some(target_mod) = self.resolve_module_expr(value) {
                        for (item, _) in names {
                            self.sym_aliases
                                .insert(item.clone(), format!("{target_mod}::{item}"));
                        }
                    }
                }
                _ => {}
            }
            stmt.visit_blocks(|block, _| self.collect_bindings(&block.statements));
        }
    }

    fn resolve_anchor_segments(&self, anchor: ModuleAnchor, segments: &[&str]) -> Option<String> {
        let joined = segments.join(".");
        let caller_parent = self
            .caller_mod
            .as_deref()
            .and_then(|m| m.rsplit_once('.').map(|(p, _)| p))
            .unwrap_or("");
        match anchor {
            ModuleAnchor::Root => (!joined.is_empty()).then_some(joined),
            ModuleAnchor::Super => {
                let grand = caller_parent
                    .rsplit_once('.')
                    .map(|(p, _)| p)
                    .unwrap_or("");
                if grand.is_empty() {
                    (!joined.is_empty()).then_some(joined)
                } else if joined.is_empty() {
                    Some(grand.to_owned())
                } else {
                    Some(format!("{grand}.{joined}"))
                }
            }
            ModuleAnchor::Local => {
                if joined.is_empty() {
                    return None;
                }
                if !caller_parent.is_empty() {
                    let local_candidate = format!("{caller_parent}.{joined}");
                    let prefix = format!("{local_candidate}.");
                    if self.all_modules.contains(&local_candidate)
                        || self.all_modules.iter().any(|m| m.starts_with(&prefix))
                    {
                        return Some(local_candidate);
                    }
                }
                Some(joined)
            }
        }
    }

    fn resolve_module_expr(&self, expr: &Expr) -> Option<String> {
        let mut tail: Vec<&str> = Vec::new();
        let mut cur = expr;
        loop {
            match &cur.kind {
                ExprKind::ModuleRef { anchor, name } => {
                    let mut segs = Vec::with_capacity(tail.len() + 1);
                    if let Some(first) = name.as_deref() {
                        segs.push(first);
                    }
                    segs.extend(tail.into_iter().rev());
                    return self.resolve_anchor_segments(*anchor, &segs);
                }
                ExprKind::Ident(alias) => {
                    let base = self.mod_aliases.get(alias)?;
                    if tail.is_empty() {
                        return Some(base.clone());
                    }
                    let mut out = base.clone();
                    for seg in tail.into_iter().rev() {
                        out.push('.');
                        out.push_str(seg);
                    }
                    return Some(out);
                }
                ExprKind::Member { object, name } => {
                    tail.push(name.as_str());
                    cur = object;
                }
                _ => return None,
            }
        }
    }

    fn resolve_member_target(&self, expr: &Expr) -> Option<(String, String)> {
        let ExprKind::Member { object, name } = &expr.kind else {
            return None;
        };
        let target_mod = self.resolve_module_expr(object)?;
        if self.all_modules.contains(&target_mod) {
            Some((target_mod, name.clone()))
        } else {
            None
        }
    }
}

pub(super) fn is_ui_function(stmt: &Stmt, is_ui_file: bool) -> bool {
    match stmt {
        Stmt::Function {
            exported,
            return_type,
            ..
        } => {
            let returns_ui = return_type.as_ref().is_some_and(|ty| {
                matches!(&ty.kind, TypeExprKind::Named(name) if name == "UiNode")
            });
            returns_ui || (*exported && is_ui_file && return_type.is_none())
        }
        _ => false,
    }
}

#[derive(Clone, Default)]
struct Facts {
    strings: BTreeSet<String>,
    /// UI data strings (slot IDs, profile keys, labels) are not texture uses.
    ui_art: BTreeSet<String>,
    actors: BTreeSet<String>,
    actor_poses: BTreeSet<(String, String)>,
    actor_defaults: BTreeSet<String>,
    actor_motions: BTreeSet<(String, String)>,
    paths: BTreeSet<String>,
    symbols: BTreeSet<String>,
    dynamic: BTreeSet<String>,
    values: BTreeMap<String, ValueSet>,
    calls: Vec<(String, Vec<(Option<String>, ValueSet)>)>,
    returns: ValueSet,
}
impl Facts {
    fn merge(&mut self, other: &Self) {
        self.strings.extend(other.strings.iter().cloned());
        self.ui_art.extend(other.ui_art.iter().cloned());
        self.actors.extend(other.actors.iter().cloned());
        self.actor_poses.extend(other.actor_poses.iter().cloned());
        self.actor_defaults.extend(other.actor_defaults.iter().cloned());
        self.actor_motions.extend(other.actor_motions.iter().cloned());
        self.paths.extend(other.paths.iter().cloned());
        self.symbols.extend(other.symbols.iter().cloned());
        self.dynamic.extend(other.dynamic.iter().cloned());
    }
}

/// Includes both branches and closures; follows function/global references,
/// not navigation edges. Unknown computed resource names remain demand-loaded
/// and are recorded explicitly. Source graphs allow bounded runtime lookahead.
pub fn analyze(documents: &BTreeMap<String, String>) -> Result<DependencyManifest, ToolError> {
    let mut textures = BTreeMap::<String, BTreeSet<String>>::new();
    let mut characters = BTreeMap::<String, CharacterAssets>::new();
    for (path, source) in documents
        .iter()
        .filter(|(p, _)| p.ends_with(".texture.hson"))
    {
        let value = hson::parse(source).map_err(|e| format!("{path}: {e}"))?;
        let map = value
            .as_map()
            .ok_or_else(|| format!("{path}: expected object"))?;
        let target_asset = match (map.get("image"), map.get("layers")) {
            (Some(_), Some(_)) => {
                return Err(format!("{path}: cannot specify both image and layers").into());
            }
            (Some(image_val), None) => {
                let image = image_val
                    .as_str()
                    .ok_or_else(|| format!("{path}: expected image string"))?;
                resolve(path, image)?
            }
            (None, Some(layers_val)) => {
                let HsonValue::Array(layers) = layers_val else {
                    return Err(format!("{path}: expected layers array").into());
                };
                if layers.is_empty() {
                    return Err(format!("{path}: layers must not be empty").into());
                }
                for (idx, layer) in layers.iter().enumerate() {
                    let layer_map = layer
                        .as_map()
                        .ok_or_else(|| format!("{path}: layer {idx} must be an object"))?;
                    let image = layer_map
                        .get("image")
                        .and_then(HsonValue::as_str)
                        .ok_or_else(|| format!("{path}: layer {idx} missing image"))?;
                    let _ = resolve(path, image)?;
                }
                path.clone()
            }
            (None, None) => {
                return Err(format!("{path}: missing image or layers").into());
            }
        };
        if let Some(name) = map.get("name").and_then(HsonValue::as_str) {
            textures
                .entry(name.into())
                .or_default()
                .insert(target_asset.clone());
        }
        if let Some(regions) = map.get("regions").and_then(HsonValue::as_map) {
            for name in regions.keys() {
                textures
                    .entry(name.clone())
                    .or_default()
                    .insert(target_asset.clone());
            }
        }
    }
    for (path, source) in documents.iter().filter(|(p, _)| p.ends_with(".char.hson")) {
        let value = hson::parse(source).map_err(|e| format!("{path}: {e}"))?;
        let map = value
            .as_map()
            .ok_or_else(|| format!("{path}: expected object"))?;
        let Some(name) = map.get("name").and_then(HsonValue::as_str) else {
            continue;
        };
        let character = characters.entry(name.into()).or_default();
        if let Some(parts) = map.get("parts").and_then(HsonValue::as_map) {
            for (part_id, part_val) in parts {
                let Some(part) = part_val.as_map() else {
                    continue;
                };
                let mut part_images = BTreeSet::new();
                if let Some(texture) = part.get("texture").and_then(HsonValue::as_str) {
                    part_images.extend(
                        textures
                            .get(texture)
                            .ok_or_else(|| format!("{path}: unknown texture {texture}"))?
                            .iter()
                            .cloned(),
                    );
                }
                if let Some(image) = part.get("path").and_then(HsonValue::as_str) {
                    part_images.insert(resolve(path, image)?);
                }
                character.all.extend(part_images.iter().cloned());
                character
                    .parts
                    .entry(part_id.clone())
                    .or_default()
                    .extend(part_images);
            }
        }
        let mut raw_expressions = BTreeMap::<String, (Vec<String>, Vec<String>)>::new();
        if let Some(expressions) = map.get("expressions").and_then(HsonValue::as_map) {
            for (expr_name, expr_val) in expressions {
                match expr_val {
                    HsonValue::Array(items) => {
                        let expr_parts = items
                            .iter()
                            .filter_map(HsonValue::as_str)
                            .map(str::to_owned)
                            .collect();
                        raw_expressions.insert(expr_name.clone(), (expr_parts, Vec::new()));
                    }
                    HsonValue::Map(expr_map) => {
                        let expr_parts = expr_map
                            .get("parts")
                            .and_then(|v| match v {
                                HsonValue::Array(items) => Some(
                                    items
                                        .iter()
                                        .filter_map(HsonValue::as_str)
                                        .map(str::to_owned)
                                        .collect(),
                                ),
                                _ => None,
                            })
                            .unwrap_or_default();
                        let nested = expr_map
                            .get("expressions")
                            .and_then(|v| match v {
                                HsonValue::Array(items) => Some(
                                    items
                                        .iter()
                                        .filter_map(HsonValue::as_str)
                                        .map(str::to_owned)
                                        .collect(),
                                ),
                                _ => None,
                            })
                            .unwrap_or_default();
                        raw_expressions.insert(expr_name.clone(), (expr_parts, nested));
                    }
                    _ => {}
                }
            }
        }
        for expr_name in raw_expressions.keys() {
            let mut resolved = BTreeSet::new();
            let mut visiting = BTreeSet::new();
            resolve_character_expression(
                expr_name,
                &character.parts,
                &raw_expressions,
                &mut visiting,
                &mut resolved,
            );
            character.expressions.insert(expr_name.clone(), resolved);
        }
        let mut basis_names: Vec<String> = map
            .get("basis")
            .and_then(|v| match v {
                HsonValue::Array(items) => Some(
                    items
                        .iter()
                        .filter_map(HsonValue::as_str)
                        .map(str::to_owned)
                        .collect(),
                ),
                _ => None,
            })
            .unwrap_or_default();
        if basis_names.is_empty()
            && let Some(default_expr) = map
                .get("default_expression")
                .or_else(|| map.get("defaultExpression"))
                .and_then(HsonValue::as_str)
        {
            basis_names.push(default_expr.to_owned());
        }
        for basis_name in &basis_names {
            if let Some(images) = character.expressions.get(basis_name) {
                character.basis.extend(images.iter().cloned());
            }
        }
        if let Some(motions) = map.get("motions").and_then(HsonValue::as_map) {
            for (motion_name, motion_val) in motions {
                if let Some(HsonValue::Array(frames)) =
                    motion_val.as_map().and_then(|m| m.get("frames"))
                {
                    let mut images = character.basis.clone();
                    for frame in frames.iter().filter_map(HsonValue::as_str) {
                        if let Some(frame_images) = character.expressions.get(frame) {
                            images.extend(frame_images.iter().cloned());
                        }
                    }
                    if !images.is_empty() {
                        character.motions.insert(motion_name.clone(), images);
                    }
                }
            }
        }
    }
    let mut scripts = BTreeMap::new();
    let mut definitions = BTreeMap::<String, Facts>::new();
    let mut definition_owners = BTreeMap::<String, String>::new();
    let mut local_definitions = BTreeMap::<(String, String), Facts>::new();
    let mut function_names = BTreeSet::new();
    let mut exports = BTreeMap::new();
    let programs: BTreeMap<_, _> = documents
        .iter()
        .filter(|(p, _)| p.ends_with(".hks"))
        .map(|(path, source)| {
            hiraku_script::parse_program(source)
                .map(|p| (path.clone(), p))
                .map_err(|e| format!("{path}: {e:?}"))
        })
        .collect::<Result<_, _>>()?;
    let mod_by_path: BTreeMap<String, String> = programs
        .keys()
        .filter_map(|path| canonical_module_name(path).ok().map(|m| (path.clone(), m)))
        .collect();
    let all_modules: BTreeSet<String> = mod_by_path.values().cloned().collect();
    let mut contexts: BTreeMap<String, ModuleContext> = programs
        .iter()
        .map(|(path, prog)| {
            (
                path.clone(),
                ModuleContext::from_program(
                    mod_by_path.get(path).cloned(),
                    all_modules.clone(),
                    prog,
                ),
            )
        })
        .collect();
    let ui_files: BTreeSet<_> = programs
        .iter()
        .filter(|(path, program)| {
            is_ui(path)
                || program
                    .statements
                    .iter()
                    .any(|stmt| is_ui_function(stmt, false))
        })
        .map(|(path, _)| path.clone())
        .collect();
    let mut global_actor_bindings = BTreeMap::<String, String>::new();
    for (path, program) in &programs {
        let ctx = &contexts[path];
        let mod_name = mod_by_path.get(path);
        let is_ui_file = ui_files.contains(path);
        for stmt in &program.statements {
            if let Stmt::Global {
                name,
                value: Some(value),
                ..
            } = stmt
                && let Some(actor) = extract_actor_ctor(value, ctx)
            {
                if let Some(m) = mod_name {
                    global_actor_bindings.insert(format!("{m}::{name}"), actor.clone());
                }
                if !is_ui_file {
                    global_actor_bindings.insert(name.clone(), actor);
                }
            }
        }
    }
    for (path, program) in &programs {
        let ctx = contexts.get_mut(path).expect("module context");
        ctx.actor_bindings = global_actor_bindings.clone();
        collect_local_actor_bindings(&program.statements, ctx);
    }
    for (path, program) in &programs {
        let ctx = &contexts[path];
        let mod_name = mod_by_path.get(path);
        let is_ui_file = ui_files.contains(path);
        let mut facts = Facts::default();
        for stmt in &program.statements {
            match stmt {
                Stmt::Function {
                    name,
                    exported,
                    ..
                } => {
                    function_names.insert((path.clone(), name.clone()));
                    let mut body = Facts::default();
                    visit_stmt(stmt, ctx, &mut body);
                    local_definitions.insert((path.clone(), name.clone()), body.clone());
                    if *exported {
                        if let Some(m) = mod_name {
                            let qual = format!("{m}::{name}");
                            function_names.insert((path.clone(), qual.clone()));
                            local_definitions.insert((path.clone(), qual.clone()), body.clone());
                            exports.insert(qual.clone(), path.clone());
                            definitions.entry(qual.clone()).or_default().merge(&body);
                            definition_owners.insert(qual, path.clone());
                        }
                        if !is_ui_file {
                            exports.insert(name.clone(), path.clone());
                            definitions.entry(name.clone()).or_default().merge(&body);
                            definition_owners.insert(name.clone(), path.clone());
                        }
                    }
                    if is_ui_function(stmt, is_ui_file) {
                        facts.merge(&body);
                    }
                }
                Stmt::Global { name, .. } => {
                    let mut body = Facts::default();
                    visit_stmt(stmt, ctx, &mut body);
                    local_definitions.insert((path.clone(), name.clone()), body.clone());
                    if let Some(m) = mod_name {
                        let qual = format!("{m}::{name}");
                        local_definitions.insert((path.clone(), qual.clone()), body.clone());
                        definitions.entry(qual.clone()).or_default().merge(&body);
                        definition_owners.insert(qual, path.clone());
                    }
                    if !is_ui_file {
                        definitions.entry(name.clone()).or_default().merge(&body);
                        definition_owners.insert(name.clone(), path.clone());
                    }
                    facts.merge(&body);
                }
                _ => visit_stmt(stmt, ctx, &mut facts),
            }
        }
        scripts.insert(path.clone(), facts);
    }
    let mut result = DependencyManifest {
        windows: BTreeMap::new(),
        exports,
        image_bytes: BTreeMap::new(),
        version: DEPENDENCY_VERSION,
        scripts: BTreeMap::new(),
        resident: BTreeSet::new(),
        conservative: BTreeMap::new(),
    };
    for (path, facts) in scripts {
        let mut scope = BTreeMap::new();
        for (module, program) in &programs {
            if module == &path {
                scope.insert(module.clone(), program.clone());
            } else if !ui_files.contains(module) {
                let mut exports = program.clone();
                exports.statements.retain(|s| {
                    matches!(
                        s,
                        Stmt::Function { exported: true, .. } | Stmt::Global { .. }
                    )
                });
                scope.insert(module.clone(), exports);
            }
        }
        let values = value_flow(&scope, &contexts, &mod_by_path);
        let resolve = |mut facts: Facts, follow_functions: bool| -> Result<_, ToolError> {
            let mut visited = BTreeSet::new();
            let mut pending: BTreeSet<_> = facts
                .symbols
                .iter()
                .map(|name| (path.clone(), name.clone()))
                .collect();
            while let Some((module, name)) = pending.pop_first() {
                if !visited.insert((module.clone(), name.clone())) {
                    continue;
                }
                let definition = local_definitions
                    .get(&(module.clone(), name.clone()))
                    .map(|body| (&module, body))
                    .or_else(|| {
                        definitions
                            .get(&name)
                            .map(|body| (&definition_owners[&name], body))
                    });
                if let Some((owner, body)) = definition {
                    if !follow_functions && function_names.contains(&(owner.clone(), name.clone()))
                    {
                        continue;
                    }
                    pending.extend(
                        body.symbols
                            .iter()
                            .map(|symbol| (owner.clone(), symbol.clone())),
                    );
                    facts.merge(body);
                }
            }
            let mut images = BTreeSet::new();
            let names = if ui_files.contains(&path) { &facts.ui_art } else { &facts.strings };
            for name in names {
                if let Some(paths) = textures.get(name) {
                    images.extend(paths.iter().cloned());
                }
            }
            for image in &facts.paths {
                images.insert(resolve(&path, image)?);
            }
            for actor in &facts.actors {
                if let Some(character) = characters.get(actor) {
                    images.extend(character.all.iter().cloned());
                }
            }
            for (actor, pose) in &facts.actor_poses {
                if let Some(character) = characters.get(actor) {
                    images.extend(character.pose_images(pose));
                }
            }
            for actor in &facts.actor_defaults {
                if let Some(character) = characters.get(actor) {
                    images.extend(character.default_images());
                }
            }
            for (actor, motion) in &facts.actor_motions {
                if let Some(character) = characters.get(actor) {
                    images.extend(character.motion_images(motion));
                }
            }
            let mut unresolved = BTreeSet::new();
            for query in &facts.dynamic {
                let (_, symbol) = query.split_once(':').expect("internal resource query");
                if let Some(value) = lookup_dynamic_value(&values, symbol) {
                    for name in &value.strings {
                        if let Some(paths) = textures
                            .get(name)
                            .or_else(|| characters.get(name).map(|c| &c.all))
                        {
                            images.extend(paths.iter().cloned());
                        }
                        if is_image(name) && !name.contains("://") {
                            images.insert(resolve(&path, name)?);
                        }
                    }
                } else {
                    // Unknown references are demand-loaded by the runtime, for
                    // stories as well as UI. An optimization must never turn one
                    // dynamic parameter into a preload of the entire game.
                    unresolved.insert(query.clone());
                }
            }
            Ok((images, unresolved))
        };
        let ctx = &contexts[&path];
        let graph = window::build(
            &programs[&path].statements,
            mod_by_path.get(&path).map(String::as_str),
            ui_files.contains(&path),
            |stmt| {
                let mut facts = Facts::default();
                visit_stmt(stmt, ctx, &mut facts);
                let calls = facts.calls.iter().map(|(name, _)| name.clone()).collect();
                let (images, _) = resolve(facts, false)?;
                Ok((images, calls))
            },
        )?;
        result.windows.insert(path.clone(), graph);
        let (images, unresolved) = resolve(facts, true)?;
        if !unresolved.is_empty() {
            result.conservative.insert(path.clone(), unresolved);
        }
        if ui_files.contains(&path) {
            result.resident.extend(images.iter().cloned());
        }
        result.scripts.insert(path, images);
    }
    // Native calls have no script body to traverse. Keep only resolvable
    // script edges, reducing package metadata and runtime graph work.
    for graph in result.windows.values_mut() {
        for node in &mut graph.nodes {
            node.calls.retain(|name| {
                graph.functions.contains_key(name) || result.exports.contains_key(name)
            });
        }
    }
    Ok(result)
}

fn is_image(path: &str) -> bool {
    [".png", ".jpg", ".jpeg", ".webp", ".uastc.ktx2"]
        .iter()
        .any(|e| path.ends_with(e))
}
fn is_ui(path: &str) -> bool {
    path.split('/').any(|p| p == "ui")
}

const MAX_TUPLE_DEPTH: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ValueRef {
    symbol: String,
    path: Vec<u32>,
}

impl ValueRef {
    fn new(symbol: String) -> Self {
        Self {
            symbol,
            path: Vec::new(),
        }
    }

    fn to_query(&self) -> String {
        if self.path.is_empty() {
            return self.symbol.clone();
        }
        let mut out = self.symbol.clone();
        for index in &self.path {
            out.push('.');
            out.push_str(&index.to_string());
        }
        out
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
struct ValueSet {
    strings: BTreeSet<String>,
    refs: BTreeSet<ValueRef>,
    elements: BTreeMap<u32, ValueSet>,
    unknown: bool,
}
impl ValueSet {
    fn merge(&mut self, other: &Self) {
        self.merge_bounded(other, MAX_TUPLE_DEPTH);
    }

    fn merge_bounded(&mut self, other: &Self, depth: usize) {
        self.strings.extend(other.strings.iter().cloned());
        self.refs.extend(other.refs.iter().cloned());
        self.unknown |= other.unknown;
        if depth == 0 {
            if !other.elements.is_empty() {
                self.unknown = true;
            }
            return;
        }
        for (&idx, elem) in &other.elements {
            self.elements
                .entry(idx)
                .or_default()
                .merge_bounded(elem, depth - 1);
        }
    }

    fn project(&self, index: u32) -> Self {
        let mut out = Self::default();
        if self.unknown || !self.strings.is_empty() {
            out.unknown = true;
        }
        if let Some(elem) = self.elements.get(&index) {
            out.merge_bounded(elem, MAX_TUPLE_DEPTH);
        }
        for reference in &self.refs {
            if reference.path.len() < MAX_TUPLE_DEPTH {
                let mut path = reference.path.clone();
                path.push(index);
                out.refs.insert(ValueRef {
                    symbol: reference.symbol.clone(),
                    path,
                });
            } else {
                out.unknown = true;
            }
        }
        out
    }

    fn project_path(&self, path: &[u32]) -> Self {
        let mut current = self.clone();
        for &index in path {
            current = current.project(index);
        }
        current
    }
}

fn split_tuple_projection(symbol: &str) -> (&str, Vec<u32>) {
    let mut base = symbol;
    let mut rev_path = Vec::new();
    while let Some((prefix, tail)) = base.rsplit_once('.') {
        if !tail.is_empty()
            && tail.bytes().all(|b| b.is_ascii_digit())
            && let Ok(index) = tail.parse::<u32>()
        {
            rev_path.push(index);
            base = prefix;
        } else {
            break;
        }
    }
    rev_path.reverse();
    (base, rev_path)
}

fn lookup_dynamic_value(values: &BTreeMap<String, ValueSet>, symbol: &str) -> Option<ValueSet> {
    let (base, path) = split_tuple_projection(symbol);
    let root = values.get(base)?;
    let projected = if path.is_empty() {
        root.clone()
    } else {
        root.project_path(&path)
    };
    if projected.unknown || projected.strings.is_empty() {
        None
    } else {
        Some(projected)
    }
}

fn value_set(value: &Expr, ctx: &ModuleContext) -> ValueSet {
    value_set_bounded(value, ctx, MAX_TUPLE_DEPTH)
}

fn value_set_bounded(value: &Expr, ctx: &ModuleContext, depth: usize) -> ValueSet {
    let mut set = ValueSet::default();
    match &value.kind {
        ExprKind::String { value: s, interpolations, .. } if interpolations.is_empty() => {
            set.strings.insert(s.clone());
        }
        ExprKind::Ident(s) => {
            if let Some(qual) = ctx.sym_aliases.get(s) {
                set.refs.insert(ValueRef::new(qual.clone()));
            } else {
                set.refs.insert(ValueRef::new(s.clone()));
            }
        }
        ExprKind::Member { .. } => {
            if let Some((m, member)) = ctx.resolve_member_target(value) {
                set.refs.insert(ValueRef::new(format!("{m}::{member}")));
            } else {
                set.unknown = true;
            }
        }
        ExprKind::Tuple(items) => {
            if depth == 0 {
                set.unknown = true;
            } else {
                for (idx, item) in items.iter().enumerate() {
                    if let Ok(idx) = u32::try_from(idx) {
                        set.elements
                            .insert(idx, value_set_bounded(item, ctx, depth - 1));
                    }
                }
            }
        }
        ExprKind::TupleIndex { object, index, .. } => {
            set = value_set_bounded(object, ctx, depth).project(*index);
        }
        ExprKind::Call { callee, .. } if callable(callee, ctx) == "storage.thumbnail" => {
            // Runtime-generated images belong to storage, not the package.
            set.strings.insert("save-thumbnail://*".into());
        }
        ExprKind::Call { callee, .. } => {
            set.refs
                .insert(ValueRef::new(format!("return:{}", callable(callee, ctx))));
        }
        ExprKind::If { then_block, else_block, .. }
        | ExprKind::IfLet { then_block, else_block, .. } => {
            for branch in std::iter::once(then_block).chain(else_block) {
                if let Some(tail) = branch.tail_expression() {
                    set.merge_bounded(&value_set_bounded(tail, ctx, depth), depth);
                }
            }
        }
        ExprKind::Elvis { value, fallback } => {
            set.merge_bounded(&value_set_bounded(value, ctx, depth), depth);
            set.merge_bounded(&value_set_bounded(fallback, ctx, depth), depth);
        }
        ExprKind::Cast { value, .. } | ExprKind::NonNull(value) => {
            set.merge_bounded(&value_set_bounded(value, ctx, depth), depth);
        }
        ExprKind::Bool(_)
        | ExprKind::Number { .. }
        | ExprKind::Integer(_)
        | ExprKind::Null
        | ExprKind::Unit
        | ExprKind::Symbol(_) => (),
        _ => set.unknown = true,
    }
    set
}

fn expand_value_set(
    value: &mut ValueSet,
    previous: &BTreeMap<String, ValueSet>,
    depth: usize,
) {
    for reference in value.refs.clone() {
        if let Some(referenced) = previous.get(&reference.symbol) {
            let projected = referenced.project_path(&reference.path);
            value.merge_bounded(&projected, depth);
        } else {
            value.unknown = true;
        }
    }
    if depth > 0 {
        for elem in value.elements.values_mut() {
            expand_value_set(elem, previous, depth - 1);
        }
    }
}

fn bind_tuple_pattern_values(
    pattern: &hiraku_script::ast::TuplePattern,
    value: &ValueSet,
    out: &mut Facts,
) {
    match pattern {
        hiraku_script::ast::TuplePattern::Ident { name, .. } => {
            out.values.entry(name.clone()).or_default().merge(value);
        }
        hiraku_script::ast::TuplePattern::Wildcard(_)
        | hiraku_script::ast::TuplePattern::Unit(_) => {}
        hiraku_script::ast::TuplePattern::Tuple { elements, .. } => {
            for (idx, subpattern) in elements.iter().enumerate() {
                if let Ok(idx) = u32::try_from(idx) {
                    let projected = value.project(idx);
                    bind_tuple_pattern_values(subpattern, &projected, out);
                }
            }
        }
    }
}

fn bind_pattern_values(pattern: &Pattern, value: &ValueSet, out: &mut Facts) {
    match pattern {
        Pattern::Binding { name, .. } => {
            out.values.entry(name.clone()).or_default().merge(value);
        }
        Pattern::Wildcard(_)
        | Pattern::Null(_)
        | Pattern::Unit(_)
        | Pattern::Bool(_, _)
        | Pattern::Int(_, _)
        | Pattern::String(_, _) => {}
        Pattern::Tuple { elements, .. } => {
            for (idx, subpattern) in elements.iter().enumerate() {
                if let Ok(idx) = u32::try_from(idx) {
                    let projected = value.project(idx);
                    bind_pattern_values(subpattern, &projected, out);
                }
            }
        }
        Pattern::Variant { name, payload, .. } => {
            if name == "some" && payload.len() == 1 {
                bind_pattern_values(&payload[0], value, out);
            } else {
                let unknown = ValueSet {
                    unknown: true,
                    ..ValueSet::default()
                };
                for subpattern in payload {
                    bind_pattern_values(subpattern, &unknown, out);
                }
            }
        }
    }
}

fn visit_if_let_clauses(clauses: &[IfLetClause], ctx: &ModuleContext, out: &mut Facts) {
    for clause in clauses {
        match clause {
            IfLetClause::Let { pattern, value, .. } => {
                let rhs = value_set(value, ctx);
                bind_pattern_values(pattern, &rhs, out);
                expr(value, ctx, out);
            }
            IfLetClause::Condition(cond) => expr(cond, ctx, out),
        }
    }
}

/// Finite string-set propagation through assignments, function arguments and
/// returns. Union at branches/loops deliberately over-approximates execution.
/// Native/dynamic results remain unknown rather than guessing resource names.
fn value_flow(
    programs: &BTreeMap<String, hiraku_script::Program>,
    contexts: &BTreeMap<String, ModuleContext>,
    mod_by_path: &BTreeMap<String, String>,
) -> BTreeMap<String, ValueSet> {
    let mut values = BTreeMap::<String, ValueSet>::new();
    let mut functions = BTreeMap::<String, (Vec<String>, Vec<String>)>::new();
    let mut calls = Vec::new();
    let empty_ctx = ModuleContext::default();
    for (path, program) in programs {
        let ctx = contexts.get(path).unwrap_or(&empty_ctx);
        let mod_name = mod_by_path.get(path);
        for stmt in &program.statements {
            let mut facts = Facts::default();
            visit_stmt(stmt, ctx, &mut facts);
            if let Stmt::Function {
                name,
                exported,
                context_parameters,
                parameters,
                return_type,
                body,
                ..
            } = stmt
            {
                let ctx_names: Vec<String> =
                    context_parameters.iter().map(|p| p.name.clone()).collect();
                let param_names: Vec<String> = parameters.iter().map(|p| p.name.clone()).collect();
                functions.insert(name.clone(), (ctx_names.clone(), param_names.clone()));
                if let Some(tail) = body.tail_expression()
                    && (return_type.is_some()
                        || !matches!(tail.kind, ExprKind::If { .. } | ExprKind::IfLet { .. }))
                {
                    facts.returns.merge(&value_set(tail, ctx));
                }
                values
                    .entry(format!("return:{name}"))
                    .or_default()
                    .merge(&facts.returns);
                if *exported
                    && let Some(m) = mod_name
                {
                    let qual = format!("{m}::{name}");
                    functions.insert(qual.clone(), (ctx_names, param_names));
                    values
                        .entry(format!("return:{qual}"))
                        .or_default()
                        .merge(&facts.returns);
                }
            }
            for (name, value) in facts.values {
                if let Some(m) = mod_name {
                    values
                        .entry(format!("{m}::{name}"))
                        .or_default()
                        .merge(&value);
                }
                values.entry(name).or_default().merge(&value);
            }
            calls.extend(facts.calls);
        }
    }
    for (name, arguments) in calls {
        if let Some((ctx_params, parameters)) = functions.get(&name) {
            let mut pos_idx = 0usize;
            for (label, value) in arguments {
                if let Some(label) = label {
                    if ctx_params.iter().any(|p| p == &label)
                        || parameters.iter().any(|p| p == &label)
                    {
                        values.entry(label).or_default().merge(&value);
                    }
                } else if let Some(parameter) = parameters.get(pos_idx) {
                    values.entry(parameter.clone()).or_default().merge(&value);
                    pos_idx += 1;
                }
            }
        }
    }
    loop {
        let previous = values.clone();
        for value in values.values_mut() {
            expand_value_set(value, &previous, MAX_TUPLE_DEPTH);
        }
        if values == previous {
            break;
        }
    }
    values
}
fn resolve(base: &str, path: &str) -> Result<String, ToolError> {
    if path.contains("://") {
        return Ok(path.into());
    }
    let parent = base.rsplit_once('/').map(|p| p.0).unwrap_or("");
    let joined = if path.starts_with('/') {
        path.trim_start_matches('/').into()
    } else {
        format!("{parent}/{path}")
    };
    let mut parts = Vec::new();
    for part in joined.split('/') {
        match part {
            "" | "." => (),
            ".." => {
                if parts.pop().is_none() {
                    return Err(format!("resource escapes package: {base} -> {path}").into());
                }
            }
            p => parts.push(p),
        }
    }
    Ok(parts.join("/"))
}
fn block(block: &Block, ctx: &ModuleContext, out: &mut Facts) {
    for stmt in &block.statements {
        visit_stmt(stmt, ctx, out);
    }
}
fn visit_stmt(stmt: &Stmt, ctx: &ModuleContext, out: &mut Facts) {
    match stmt {
        Stmt::Let { name, value, .. } => {
            out.values
                .entry(name.clone())
                .or_default()
                .merge(&value_set(value, ctx));
        }
        Stmt::LetTuple { pattern, value, .. } => {
            let rhs = value_set(value, ctx);
            bind_tuple_pattern_values(pattern, &rhs, out);
        }
        Stmt::Global {
            name,
            value: Some(value),
            ..
        } => {
            out.values
                .entry(name.clone())
                .or_default()
                .merge(&value_set(value, ctx));
        }
        Stmt::Assign {
            target:
                Expr {
                    kind: ExprKind::Ident(name),
                    ..
                },
            value,
            ..
        } => {
            out.values
                .entry(name.clone())
                .or_default()
                .merge(&value_set(value, ctx));
        }
        Stmt::Return {
            value: Some(value), ..
        } => out.returns.merge(&value_set(value, ctx)),
        _ => (),
    }
    match stmt {
        Stmt::Return { value, .. } | Stmt::Global { value, .. } => {
            if let Some(v) = value {
                expr(v, ctx, out);
            }
        }
        Stmt::Let { value, .. }
        | Stmt::LetTuple { value, .. }
        | Stmt::LetDestructure { value, .. }
        | Stmt::Expr(value) => expr(value, ctx, out),
        Stmt::Assign { target, value, .. } => {
            expr(target, ctx, out);
            expr(value, ctx, out);
        }
        Stmt::Property { getter, setter, .. } => {
            block(getter, ctx, out);
            if let Some((_, b)) = setter {
                block(b, ctx, out);
            }
        }
        Stmt::Extend { methods, .. } | Stmt::Protocol { methods, .. } => {
            for s in methods {
                visit_stmt(s, ctx, out);
            }
        }
        Stmt::Function { body, .. } => block(body, ctx, out),
        Stmt::While {
            condition, body, ..
        } => {
            expr(condition, ctx, out);
            block(body, ctx, out);
        }
        Stmt::WhileLet { clauses, body, .. } => {
            visit_if_let_clauses(clauses, ctx, out);
            block(body, ctx, out);
        }
        Stmt::TypeAlias { .. }
        | Stmt::Struct { .. }
        | Stmt::Enum { .. }
        | Stmt::Break { .. }
        | Stmt::Continue { .. } => (),
    }
}
fn callable(expr: &Expr, ctx: &ModuleContext) -> String {
    if let Some((target_mod, member)) = ctx.resolve_member_target(expr) {
        return format!("{target_mod}::{member}");
    }
    match &expr.kind {
        ExprKind::Ident(n) => ctx.sym_aliases.get(n).cloned().unwrap_or_else(|| n.clone()),
        ExprKind::Member { object, name } => format!("{}.{name}", callable(object, ctx)),
        _ => String::new(),
    }
}
fn expr(value: &Expr, ctx: &ModuleContext, out: &mut Facts) {
    expr_with_receiver(value, ctx, out, false);
}

/// Carry the modifier only down its receiver chain, not into arguments or
/// sibling expressions. `image(a).stretch().placeholder(b)` prewarms b, not a.
fn expr_with_receiver(value: &Expr, ctx: &ModuleContext, out: &mut Facts, deferred: bool) {
    match &value.kind {
        ExprKind::If {
            condition,
            then_block,
            else_block,
        } => {
            expr(condition, ctx, out);
            block(then_block, ctx, out);
            if let Some(b) = else_block {
                block(b, ctx, out);
            }
        }
        ExprKind::IfLet {
            clauses,
            then_block,
            else_block,
        } => {
            visit_if_let_clauses(clauses, ctx, out);
            block(then_block, ctx, out);
            if let Some(b) = else_block {
                block(b, ctx, out);
            }
        }
        ExprKind::When { value, arms } => {
            let subject_vs = value_set(value, ctx);
            expr(value, ctx, out);
            for arm in arms {
                match &arm.pattern {
                    WhenPattern::Variant { name, payload } => {
                        if name == "some" && payload.len() == 1 {
                            bind_pattern_values(&payload[0], &subject_vs, out);
                        } else {
                            let unknown = ValueSet {
                                unknown: true,
                                ..ValueSet::default()
                            };
                            for subpattern in payload {
                                bind_pattern_values(subpattern, &unknown, out);
                            }
                        }
                    }
                    WhenPattern::Tuple { elements } => {
                        for (idx, subpattern) in elements.iter().enumerate() {
                            if let Ok(idx) = u32::try_from(idx) {
                                let projected = subject_vs.project(idx);
                                bind_pattern_values(subpattern, &projected, out);
                            }
                        }
                    }
                    WhenPattern::Is { .. } | WhenPattern::Null | WhenPattern::Else => {}
                }
                if let Some(guard) = &arm.guard {
                    expr(guard, ctx, out);
                }
                block(&arm.body, ctx, out);
            }
        }
        ExprKind::String { value: s, interpolations, .. } => {
            out.strings.insert(s.clone());
            for value in interpolations {
                expr(value, ctx, out);
            }
        }
        ExprKind::Ident(s) => {
            if let Some(qual) = ctx.sym_aliases.get(s) {
                out.symbols.insert(qual.clone());
            } else {
                out.symbols.insert(s.clone());
            }
        }
        ExprKind::Member { object, .. } | ExprKind::SafeMember { object, .. } => {
            if let Some((target_mod, member)) = ctx.resolve_member_target(value) {
                out.symbols.insert(format!("{target_mod}::{member}"));
            }
            expr_with_receiver(object, ctx, out, deferred);
        }
        ExprKind::TupleIndex { object, .. } => {
            expr_with_receiver(object, ctx, out, deferred);
        }
        ExprKind::UnaryMinus(v)
        | ExprKind::Not(v)
        | ExprKind::NonNull(v)
        | ExprKind::Cast { value: v, .. } => expr(v, ctx, out),
        ExprKind::Elvis { value, fallback } => {
            expr(value, ctx, out);
            expr(fallback, ctx, out);
        }
        ExprKind::Binary { op, left, right } => {
            if *op == BinaryOp::Colon
                && (extract_actor_ctor(left, ctx).is_some()
                    || ctx.resolve_actor_binding(left).is_some())
            {
                expr(right, ctx, out);
            } else {
                expr(left, ctx, out);
                expr(right, ctx, out);
            }
        }
        ExprKind::Call {
            callee,
            arguments,
            trailing_block,
            ..
        } => {
            if let Some((actor, methods)) = peel_actor_chain(value, ctx) {
                let mut poses = Vec::new();
                let mut motions = Vec::new();
                let mut has_dynamic_pose = false;
                let mut has_dynamic_motion = false;
                let mut has_show = false;
                let mut has_alias_or_clone = false;
                for (method, call_name, args, trailing) in methods {
                    out.calls.push((
                        call_name,
                        args.iter()
                            .map(|a| (a.label.clone(), value_set(&a.value, ctx)))
                            .collect(),
                    ));
                    match method {
                        "pose" => {
                            if let Some(arg) = args.first() {
                                if let ExprKind::String {
                                    value: s,
                                    interpolations,
                                    ..
                                } = &arg.value.kind
                                    && interpolations.is_empty()
                                {
                                    poses.push(s.clone());
                                } else {
                                    has_dynamic_pose = true;
                                }
                            } else {
                                has_dynamic_pose = true;
                            }
                        }
                        "motion" | "play" => {
                            if let Some(arg) = args.first() {
                                if let ExprKind::String {
                                    value: s,
                                    interpolations,
                                    ..
                                } = &arg.value.kind
                                    && interpolations.is_empty()
                                {
                                    motions.push(s.clone());
                                } else {
                                    has_dynamic_motion = true;
                                }
                            } else {
                                has_dynamic_motion = true;
                            }
                        }
                        "show" => has_show = true,
                        "alias" | "clone" => has_alias_or_clone = true,
                        _ => {}
                    }
                    for a in args {
                        expr(&a.value, ctx, out);
                    }
                    if let Some(b) = trailing {
                        block(b, ctx, out);
                    }
                }
                if has_alias_or_clone || has_dynamic_pose || has_dynamic_motion {
                    out.actors.insert(actor);
                } else if !poses.is_empty() || !motions.is_empty() {
                    for p in poses {
                        out.actor_poses.insert((actor.clone(), p));
                    }
                    for m in motions {
                        out.actor_motions.insert((actor.clone(), m));
                    }
                } else if has_show {
                    out.actor_defaults.insert(actor);
                }
                return;
            }
            let name = callable(callee, ctx);
            if name == "char" {
                if let Some(hiraku_script::Argument {
                    value:
                        Expr {
                            kind: ExprKind::String { value: actor, .. },
                            ..
                        },
                    ..
                }) = arguments.first()
                {
                    out.actors.insert(actor.clone());
                }
            }
            out.calls.push((
                name.clone(),
                arguments
                    .iter()
                    .map(|a| (a.label.clone(), value_set(&a.value, ctx)))
                    .collect(),
            ));
            let member = match &callee.kind {
                ExprKind::Member { name, .. } | ExprKind::SafeMember { name, .. } => Some(name.as_str()),
                _ => None,
            };
            let image_call = matches!(name.as_str(), "image" | "__uiImage" | "ui.widgets.image");
            let first_art = matches!(name.as_str(), "char" | "bg" | "cg") || (image_call && !deferred)
                || matches!(member, Some("background" | "buttonImage" | "hoveredButtonImage" | "underlineImage"));
            if first_art || name == "scene.picture" {
                if let Some(arg) = arguments.get(usize::from(name == "scene.picture")) {
                    image_argument(&arg.value, ctx, out, name == "char");
                }
            }
            if member == Some("placeholder") && image_receiver(callee, ctx) {
                if let Some(arg) = arguments.first() { image_argument(&arg.value, ctx, out, false); }
            }
            if member == Some("skin") {
                for arg in arguments { if !matches!(arg.value.kind, ExprKind::Null) { image_argument(&arg.value, ctx, out, false); } }
            } else if member == Some("shader") {
                if let Some(ExprKind::List(items)) = arguments.get(1).map(|a| &a.value.kind) {
                    for item in items { image_argument(item, ctx, out, false); }
                }
            }
            expr_with_receiver(callee, ctx, out, deferred || member == Some("placeholder"));
            for a in arguments {
                expr(&a.value, ctx, out);
            }
            if let Some(b) = trailing_block {
                block(b, ctx, out);
            }
        }
        ExprKind::Tuple(v) | ExprKind::List(v) => {
            for v in v {
                expr(v, ctx, out);
            }
        }
        ExprKind::StructLiteral(fields) | ExprKind::TypedStructLiteral { fields, .. } => {
            for f in fields {
                expr(&f.value, ctx, out);
            }
        }
        ExprKind::Lambda { body, .. } | ExprKind::Block(body) => block(body, ctx, out),
        _ => (),
    }
}

fn static_char_call_actor(expr: &Expr, ctx: &ModuleContext) -> Option<String> {
    let ExprKind::Call {
        callee, arguments, ..
    } = &expr.kind
    else {
        return None;
    };
    if callable(callee, ctx) != "char" {
        return None;
    }
    let arg = arguments.first()?;
    if let ExprKind::String {
        value,
        interpolations,
        ..
    } = &arg.value.kind
        && interpolations.is_empty()
    {
        Some(value.clone())
    } else {
        None
    }
}

fn extract_actor_ctor(expr: &Expr, ctx: &ModuleContext) -> Option<String> {
    if let Some(actor) = static_char_call_actor(expr, ctx) {
        return Some(actor);
    }
    if let ExprKind::Call { callee, .. } = &expr.kind
        && let ExprKind::Member { object, name } | ExprKind::SafeMember { object, name } =
            &callee.kind
        && matches!(name.as_str(), "alias" | "clone")
    {
        return extract_actor_ctor(object, ctx);
    }
    None
}

fn collect_local_actor_bindings(stmts: &[Stmt], ctx: &mut ModuleContext) {
    for stmt in stmts {
        match stmt {
            Stmt::Let { name, value, .. } => {
                if let Some(actor) = extract_actor_ctor(value, ctx) {
                    ctx.actor_bindings.insert(name.clone(), actor);
                }
            }
            _ => {}
        }
        stmt.visit_blocks(|block, _| collect_local_actor_bindings(&block.statements, ctx));
    }
}

type ActorChainMethod<'a> = (
    &'a str,
    String,
    &'a [hiraku_script::Argument],
    Option<&'a Block>,
);

fn peel_actor_chain<'a>(
    expr: &'a Expr,
    ctx: &ModuleContext,
) -> Option<(String, Vec<ActorChainMethod<'a>>)> {
    let mut methods = Vec::new();
    let mut cur = expr;
    while let ExprKind::Call {
        callee,
        arguments,
        trailing_block,
        ..
    } = &cur.kind
    {
        let (object, method) = match &callee.kind {
            ExprKind::Member { object, name } | ExprKind::SafeMember { object, name } => {
                (object.as_ref(), name.as_str())
            }
            _ => break,
        };
        methods.push((
            method,
            callable(callee, ctx),
            arguments.as_slice(),
            trailing_block.as_ref(),
        ));
        cur = object;
    }
    if methods.is_empty() {
        return None;
    }
    let actor = static_char_call_actor(cur, ctx).or_else(|| ctx.resolve_actor_binding(cur))?;
    methods.reverse();
    Some((actor, methods))
}

fn image_receiver(expr: &Expr, ctx: &ModuleContext) -> bool {
    match &expr.kind {
        ExprKind::Member { object, .. } | ExprKind::SafeMember { object, .. } => image_receiver(object, ctx),
        ExprKind::Call { callee, .. } => matches!(callable(callee, ctx).as_str(), "image" | "__uiImage" | "ui.widgets.image") || image_receiver(callee, ctx),
        _ => false,
    }
}

fn record_static_art(path: &str, out: &mut Facts, actor: bool) {
    if actor {
        out.actors.insert(path.to_owned());
    } else {
        out.ui_art.insert(path.to_owned());
        if is_image(path) {
            out.paths.insert(path.to_owned());
        }
    }
}

fn image_argument(value: &Expr, ctx: &ModuleContext, out: &mut Facts, actor: bool) {
    match &value.kind {
        ExprKind::If { then_block, else_block, .. }
        | ExprKind::IfLet { then_block, else_block, .. } => {
            for branch in std::iter::once(then_block).chain(else_block) {
                if let Some(tail) = branch.tail_expression() {
                    image_argument(tail, ctx, out, actor);
                }
            }
        }
        ExprKind::String {
            value: path,
            interpolations,
            ..
        } if interpolations.is_empty() => {
            out.ui_art.insert(path.clone());
            if is_image(path) { out.paths.insert(path.clone()); }
        }
        ExprKind::TupleIndex { .. } => {
            let vs = value_set(value, ctx);
            let prefix = if actor { "char" } else { "texture" };
            for name in &vs.strings {
                record_static_art(name, out, actor);
            }
            for reference in &vs.refs {
                out.dynamic
                    .insert(format!("{prefix}:{}", reference.to_query()));
            }
            if vs.unknown || (vs.strings.is_empty() && vs.refs.is_empty()) {
                out.dynamic.insert(format!("{prefix}:*"));
            }
        }
        _ => {
            let symbol = match &value.kind {
                ExprKind::Ident(s) => ctx.sym_aliases.get(s).cloned().unwrap_or_else(|| s.clone()),
                ExprKind::Member { .. } => ctx
                    .resolve_member_target(value)
                    .map(|(m, member)| format!("{m}::{member}"))
                    .unwrap_or_else(|| "*".into()),
                ExprKind::Call { callee, .. } => format!("return:{}", callable(callee, ctx)),
                _ => "*".into(),
            };
            out.dynamic.insert(format!("{}:{symbol}", if actor { "char" } else { "texture" }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conditional_image_names_stay_finite_across_arguments_bindings_and_returns() {
        let mut docs = BTreeMap::new();
        for id in ["alice", "bob", "frame", "loading", "unused"] {
            docs.insert(format!("{id}.texture.hson"), format!(".{{ name: \"{id}\", image: \"{id}.png\" }}"));
        }
        docs.insert("ui/menu.hks".into(), r#"
            fn pick() -> String { if mode { "alice" } else if ready { "bob" } else { "alice" } }
            global fn view() -> UiNode {
                let selected = if mode { pick() } else { "loading" }
                column { image(selected); image(if ready { "frame" } else { "loading" }) }
            }
        "#.into());
        let manifest = analyze(&docs).unwrap();
        assert_eq!(manifest.resident, BTreeSet::from([
            "alice.png".into(), "bob.png".into(), "frame.png".into(), "loading.png".into(),
        ]));
        assert!(manifest.conservative.is_empty());
    }

    #[test]
    fn placeholder_images_do_not_enter_entry_windows_or_resident_art() {
        let mut docs = BTreeMap::new();
        for id in ["frame", "loading", "cold", "also-used", "profile-only"] {
            docs.insert(format!("{id}.texture.hson"), format!(".{{ name: \"{id}\", image: \"{id}.png\" }}"));
        }
        docs.insert("ui/gallery.hks".into(), r#"
            fn preview(id: String) -> UiNode { image(id).stretch().placeholder("loading") }
            global fn view() -> UiNode {
                column {
                    image("frame"); preview("cold"); image("also-used").placeholder("loading")
                    image("also-used"); text("profile-only")
                }
            }
        "#.into());
        let manifest = analyze(&docs).expect("analyze deferred gallery");
        let expected = BTreeSet::from(["frame.png".into(), "loading.png".into(), "also-used.png".into()]);
        assert_eq!(manifest.resident, expected);
        assert_eq!(manifest.scripts["ui/gallery.hks"], expected);
        assert!(manifest.windows["ui/gallery.hks"].nodes.iter().all(|node| node.images.is_subset(&expected)));
    }

    #[test]
    fn parameterized_ui_and_returned_images_do_not_pin_unrelated_textures() {
        let docs = BTreeMap::from([
            ("atlas.texture.hson".into(), ".{ name: \"ui/button\", image: \"ui.png\" }".into()),
            ("alice.texture.hson".into(), ".{ name: \"alice\", image: \"alice.png\" }".into()),
            ("bob.texture.hson".into(), ".{ name: \"bob\", image: \"bob.png\" }".into()),
            ("ui/main.hks".into(), "fn art(name: String) -> UiNode { image(name) }; fn selected() -> String { if true { return \"alice\" }; return \"ui/button\" }; global fn view() -> UiNode { column { art(selected()); art(storage.thumbnail(\"slot\")!); text(\"missing.png\") } }".into()),
        ]);
        let manifest = analyze(&docs).expect("analyze parameter flow");
        assert_eq!(
            manifest.resident,
            BTreeSet::from(["ui.png".into(), "alice.png".into()])
        );
        assert!(manifest.conservative.is_empty());
    }

    #[test]
    fn dialogue_character_names_do_not_preload_character_art() {
        let docs = BTreeMap::from([
            (
                "alice.char.hson".into(),
                ".{ name: \"alice\", parts: .{ body: .{ path: \"alice.png\" } } }".into(),
            ),
            (
                "ui/name.hks".into(),
                "global fn view(speaker: String) -> UiNode { if speaker == \"alice\" { text(\"Alice\") } else { text(\"\") } }".into(),
            ),
        ]);
        assert!(analyze(&docs).expect("name UI").resident.is_empty());
    }

    #[test]
    fn exported_function_resolves_helpers_via_first_class_module_refs() {
        let docs = BTreeMap::from([
            (
                "atlas.texture.hson".into(),
                ".{ name: \"room\", image: \"room.png\" }".into(),
            ),
            (
                "hall.texture.hson".into(),
                ".{ name: \"hall\", image: \"hall.png\" }".into(),
            ),
            (
                "shared.hks".into(),
                "fn helper() { bg(\"room\") }; global fn enter() { helper() }; global fn hallWay() { bg(\"hall\") }".into(),
            ),
            (
                "scene_direct.hks".into(),
                "fn helper() { \"Not an image\" }; @shared.enter()".into(),
            ),
            (
                "scene_destructured.hks".into(),
                "let .{ hallWay } = @shared\nhallWay()".into(),
            ),
        ]);
        let manifest = analyze(&docs).expect("module-local helper");
        assert!(manifest.scripts["scene_direct.hks"].contains("room.png"));
        assert!(!manifest.scripts["scene_direct.hks"].contains("hall.png"));
        assert!(manifest.scripts["scene_destructured.hks"].contains("hall.png"));
    }

    #[test]
    fn computed_resource_is_explicitly_conservative() {
        let docs = BTreeMap::from([
            (
                "atlas.texture.hson".into(),
                ".{ name: \"background\", image: \"atlas.png\" }".into(),
            ),
            ("scene.hks".into(), "bg(getBackground())".into()),
        ]);
        let manifest = analyze(&docs).expect("analyze computed reference");
        assert!(manifest.scripts["scene.hks"].is_empty());
        assert!(manifest.conservative["scene.hks"].contains("texture:return:getBackground"));
    }

    #[test]
    fn character_pose_and_modifier_chains_narrow_dependencies() {
        let docs = BTreeMap::from([
            (
                "hero.char.hson".into(),
                r#".{
                    name: "hero",
                    parts: .{
                        body: .{ path: "hero_body.png" },
                        smile: .{ path: "hero_smile.png" },
                        angry: .{ path: "hero_angry.png" },
                        unused: .{ path: "hero_unused.png" }
                    },
                    basis: ["base"],
                    expressions: .{
                        base: ["body"],
                        happy: .{ parts: ["smile"] },
                        mad: .{ parts: ["angry"] }
                    }
                }"#
                .into(),
            ),
            (
                "actors.hks".into(),
                "global let hero = char(\"hero\")".into(),
            ),
            (
                "scene.hks".into(),
                r#"
                let .{ hero } = @actors
                char("hero").pose("happy").show()
                char("hero").hide().time(200ms)
                hero.pose("mad").at(.center).show()
                hero: "Hello!"
                "#
                .into(),
            ),
        ]);
        let manifest = analyze(&docs).expect("analyze narrowed character poses");
        assert_eq!(
            manifest.scripts["scene.hks"],
            BTreeSet::from([
                "hero_body.png".into(),
                "hero_smile.png".into(),
                "hero_angry.png".into(),
            ])
        );
        let nodes = &manifest.windows["scene.hks"].nodes;
        assert!(
            nodes.iter().any(|n| n.images
                == BTreeSet::from(["hero_body.png".into(), "hero_smile.png".into()])),
            "expected happy pose node to only include body + smile: {nodes:?}"
        );
        assert!(
            nodes.iter().any(|n| n.images
                == BTreeSet::from(["hero_body.png".into(), "hero_angry.png".into()])),
            "expected mad pose node via actor binding to only include body + angry: {nodes:?}"
        );
        assert!(
            nodes.iter().all(|n| !n.images.contains("hero_unused.png")),
            "unused character part should never leak into narrowed scene nodes"
        );
    }

    #[test]
    fn tuple_destructuring_and_indexing_propagate_static_texture_names() {
        let mut docs = BTreeMap::new();
        for id in ["alice", "bob", "carol", "dave", "eve", "frank", "unused"] {
            docs.insert(
                format!("{id}.texture.hson"),
                format!(".{{ name: \"{id}\", image: \"{id}.png\" }}"),
            );
        }
        docs.insert(
            "ui/menu.hks".into(),
            r#"
            fn pickPair() -> (String, Int) {
                if mode { ("carol", 1) } else { ("dave", 2) }
            }
            fn showPair(pair: (String, Int)) -> UiNode {
                let (fromParam, _) = pair
                image(fromParam)
            }
            global fn view() -> UiNode {
                let (portrait, _) = ("alice", 1)
                let pair = ("bob", 2)
                let nested = (("eve", "frank"), 3)
                let ((nestedA, _), _) = nested
                let (fromCall, _) = pickPair()
                column {
                    image(portrait)
                    image(pair.0)
                    image(nestedA)
                    image(nested.0.1)
                    image(fromCall)
                    image(pickPair().0)
                    showPair(("alice", 1))
                }
            }
            "#
            .into(),
        );
        let manifest = analyze(&docs).expect("analyze tuple asset flow");
        let expected = BTreeSet::from([
            "alice.png".into(),
            "bob.png".into(),
            "carol.png".into(),
            "dave.png".into(),
            "eve.png".into(),
            "frank.png".into(),
        ]);
        assert_eq!(manifest.resident, expected);
        assert!(
            manifest.conservative.is_empty(),
            "expected no conservative fallbacks, got {:?}",
            manifest.conservative
        );
    }

    #[test]
    fn dynamic_tuple_elements_remain_conservative_without_poisoning_known_siblings() {
        let mut docs = BTreeMap::new();
        for id in ["alice", "unused"] {
            docs.insert(
                format!("{id}.texture.hson"),
                format!(".{{ name: \"{id}\", image: \"{id}.png\" }}"),
            );
        }
        docs.insert(
            "ui/dynamic_tuple.hks".into(),
            r#"
            global fn view() -> UiNode {
                let mixed = ("alice", getDynamic())
                let (known, unknownItem) = mixed
                let unknownPair = getDynamicPair()
                var cyclic = ("alice", 1)
                cyclic = (cyclic, 2)
                column {
                    image(known)
                    image(mixed.0)
                    image(unknownItem)
                    image(unknownPair.0)
                }
            }
            "#
            .into(),
        );
        let manifest = analyze(&docs).expect("analyze mixed dynamic tuple");
        assert_eq!(manifest.resident, BTreeSet::from(["alice.png".into()]));
        let conservative = &manifest.conservative["ui/dynamic_tuple.hks"];
        assert!(
            conservative.contains("texture:unknownItem"),
            "expected unknownItem in conservative: {conservative:?}"
        );
        assert!(
            conservative.contains("texture:unknownPair.0"),
            "expected unknownPair.0 in conservative: {conservative:?}"
        );
        assert!(
            !conservative.contains("texture:known") && !conservative.contains("texture:mixed.0"),
            "known sibling should not be poisoned: {conservative:?}"
        );
    }

    #[test]
    fn r2_p2_08_explicit_context_override_propagates_static_asset_bindings() {
        let mut docs = BTreeMap::new();
        docs.insert(
            "alice.texture.hson".into(),
            ".{ name: \"alice\", image: \"alice.png\" }".into(),
        );
        docs.insert(
            "scripts/ctx_asset.hks".into(),
            r#"
            @:context(pic: String)
            fn draw() {
                image(pic)
            }
            draw(pic: "alice")
            "#
            .into(),
        );
        let manifest = analyze(&docs).expect("analyze explicit context override");
        assert!(
            manifest
                .scripts
                .get("scripts/ctx_asset.hks")
                .is_some_and(|assets| assets.contains("alice.png")),
            "expected alice.png in scripts/ctx_asset.hks from explicit context override, got: {manifest:?}"
        );
        assert!(
            manifest.conservative.is_empty(),
            "expected no conservative fallback for resolved context override, got: {:?}",
            manifest.conservative
        );
    }
}
