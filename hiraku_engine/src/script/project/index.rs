//! A directory snapshot owns the texts. This index keeps directory-derived
//! canonical module names and `@` dependency edges requested for one entry.
use hiraku_script::{
    ScriptSource,
    ast::ModuleAnchor,
    project::{
        canonical_module_name,
        references::SourceReferences,
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
};

#[derive(Default)]
struct Unit {
    module_name: String,
    dependencies: OnceLock<Result<Dependencies, String>>,
}

struct Dependencies {
    /// Modules directly referenced via `@...` (including UI component modules,
    /// `story.call(@...)` targets, and cross-module member/type reads).
    modules: Vec<usize>,
    /// Modules referenced only as transition targets (`story.goto(@...)`,
    /// `.onExpire(@...)`) whose module identity must exist in the link set
    /// without compiling or recursing into their bodies.
    shallow_modules: Vec<usize>,
    /// True if a dynamic `story.call(var)` could target any story module.
    dynamic_call: bool,
}

pub(crate) struct StoryIndex {
    paths: BTreeMap<String, usize>,
    modules: BTreeMap<String, usize>,
    units: Vec<Unit>,
}

impl StoryIndex {
    pub(crate) fn new(sources: &[ScriptSource]) -> Result<Self, String> {
        let mut index = Self {
            paths: BTreeMap::new(),
            modules: BTreeMap::new(),
            units: (0..sources.len()).map(|_| Unit::default()).collect(),
        };
        let mut order: Vec<_> = (0..sources.len())
            .filter(|&id| sources[id].path.ends_with(".hks"))
            .collect();
        order.sort_unstable_by(|&a, &b| sources[a].path.cmp(&sources[b].path));
        for id in order {
            let source = &sources[id];
            if index.paths.insert(source.path.clone(), id).is_some() {
                return Err(format!("duplicate script path `{}`", source.path));
            }
            let module_name = match &source.namespace {
                Some(ns) => ns.clone(),
                None => canonical_module_name(&source.path)?,
            };
            if let Some(old) = index.modules.insert(module_name.clone(), id) {
                return Err(format!(
                    "duplicate module `{module_name}` in `{}` and `{}`",
                    sources[old].path, source.path
                ));
            }
            index.units[id].module_name = module_name;
        }
        Ok(index)
    }

    pub(super) fn path_for_module(&self, module: &str) -> Option<usize> {
        self.modules.get(module).copied()
    }

    /// Resolve a `@` path (`anchor`, `segments`) relative to `origin_module` to
    /// the owning module index (handling member tails like `@ui.title.title`).
    fn resolve_at_module(
        &self,
        origin_module: &str,
        anchor: ModuleAnchor,
        segments: &[String],
    ) -> Option<usize> {
        let current_dir = origin_module
            .rsplit_once('.')
            .map(|(dir, _)| dir)
            .unwrap_or("");
        let prefix = match anchor {
            ModuleAnchor::Root => "",
            ModuleAnchor::Local => current_dir,
            ModuleAnchor::Super => {
                if current_dir.is_empty() {
                    return None;
                }
                current_dir
                    .rsplit_once('.')
                    .map(|(parent, _)| parent)
                    .unwrap_or("")
            }
        };
        let mut parts: Vec<&str> = Vec::new();
        if !prefix.is_empty() {
            parts.extend(prefix.split('.'));
        }
        parts.extend(segments.iter().map(String::as_str));
        for len in (1..=parts.len()).rev() {
            let candidate = parts[..len].join(".");
            if let Some(&id) = self.modules.get(&candidate) {
                return Some(id);
            }
        }
        None
    }

    /// Collect the entry's reachable closure (including `@` module dependencies,
    /// UI component stubs, `story.call(@...)` targets, and any extra retained libraries).
    /// Transitive dependency closure for a UI entry module.
    ///
    /// Does not recurse through story scripts (replaced by empty module stubs in UI
    /// compilation) or non-entry modal UI screens (replaced by signature stubs), so
    /// opening or checking a UI screen never drags in the project's story graph or
    /// unrelated screens via `story.goto(@super.startup)` / `ui.open(...)`.
    pub(crate) fn ui_sources_for(
        &self,
        sources: &[ScriptSource],
        entry: &str,
    ) -> Result<Vec<usize>, String> {
        let &entry_id = self
            .paths
            .get(entry)
            .or_else(|| self.modules.get(entry))
            .or_else(|| {
                canonical_module_name(entry)
                    .ok()
                    .and_then(|module| self.modules.get(&module))
            })
            .ok_or_else(|| format!("UI entry `{entry}` is missing"))?;
        let mut selected = BTreeSet::new();
        let mut pending = vec![entry_id];
        while let Some(id) = pending.pop() {
            if !selected.insert(id) {
                continue;
            }
            if id != entry_id {
                let src = &sources[id].source;
                let is_modal = crate::script::ui_contracts::is_modal_ui_screen_source(src);
                let keep_full = !is_modal
                    && (crate::script::ui_contracts::is_ui_module_source(src)
                        || crate::script::ui_contracts::is_ui_compatible_declaration_module(src));
                if !keep_full {
                    // Modal screens are replaced by declaration stubs that may still
                    // preserve `@` type imports (e.g. `Reply`) referenced in their signature.
                    if is_modal {
                        let stub = crate::script::ui_contracts::story_stub_for_ui_module(&sources[id]);
                        if let Ok(program) = hiraku_script::parse_program(&stub.source)
                            && let Ok(facts) = SourceReferences::collect(&program, "story.call")
                        {
                            let origin_module = &self.units[id].module_name;
                            for (anchor, segments) in &facts.module_refs {
                                if let Some(target_id) =
                                    self.resolve_at_module(origin_module, *anchor, segments)
                                {
                                    pending.push(target_id);
                                }
                            }
                        }
                    }
                    continue;
                }
            }
            let deps = self.units[id]
                .dependencies
                .get_or_init(|| self.dependencies(sources, id))
                .as_ref()
                .map_err(Clone::clone)?;
            pending.extend(deps.modules.iter().copied());
            // Shallow transition targets (e.g. `story.goto(@super.startup)` inside
            // `.onClick`) must exist as module stubs without recursing into their bodies.
            selected.extend(deps.shallow_modules.iter().copied());
        }
        let mut selected: Vec<_> = selected.into_iter().collect();
        selected.sort_unstable_by(|&a, &b| sources[a].path.cmp(&sources[b].path));
        Ok(selected)
    }

    /// Collect the entry's reachable closure for story compilation.
    ///
    /// Returns `(source_id, stub_only)` pairs sorted by path. `stub_only == true`
    /// indicates modules referenced only as transition targets (`story.goto(@...)`,
    /// `.onExpire(@...)`), which only need an empty module stub so the caller
    /// compiles without dragging the entire game's story graph into every entry.
    pub(crate) fn sources_for(
        &self,
        sources: &[ScriptSource],
        entry: &str,
        libraries: &[String],
    ) -> Result<Vec<(usize, bool)>, String> {
        let &entry_id = self
            .paths
            .get(entry)
            .or_else(|| self.modules.get(entry))
            .or_else(|| {
                canonical_module_name(entry)
                    .ok()
                    .and_then(|module| self.modules.get(&module))
            })
            .ok_or_else(|| format!("story entry `{entry}` is missing"))?;
        let mut full = BTreeSet::new();
        let mut shallow = BTreeSet::new();
        let mut pending = vec![entry_id];
        pending.extend(
            libraries
                .iter()
                .filter_map(|path| self.paths.get(path).or_else(|| self.modules.get(path)).copied()),
        );
        let mut dynamic = false;
        while let Some(id) = pending.pop() {
            if !full.insert(id) {
                continue;
            }
            if id != entry_id
                && (crate::script::ui_contracts::is_ui_module_source(&sources[id].source)
                    || crate::script::ui_contracts::is_ui_only_module(&sources[id].source))
            {
                // UI modules are replaced by signature stubs during story compilation.
                // Only scan the stub's `@` type references so we do not pull in UI
                // helper widgets or `.onClick { story.goto(...) }` bodies.
                let stub = crate::script::ui_contracts::story_stub_for_ui_module(&sources[id]);
                if let Ok(program) = hiraku_script::parse_program(&stub.source)
                    && let Ok(facts) = SourceReferences::collect(&program, "story.call")
                {
                    let origin_module = &self.units[id].module_name;
                    for (anchor, segments) in &facts.module_refs {
                        if let Some(target_id) =
                            self.resolve_at_module(origin_module, *anchor, segments)
                        {
                            pending.push(target_id);
                        }
                    }
                }
                continue;
            }
            let deps = self.units[id]
                .dependencies
                .get_or_init(|| self.dependencies(sources, id))
                .as_ref()
                .map_err(Clone::clone)?;
            pending.extend(deps.modules.iter().copied());
            shallow.extend(deps.shallow_modules.iter().copied());
            if deps.dynamic_call && !dynamic {
                dynamic = true;
                pending.extend(self.paths.values().copied());
            }
        }
        let mut selected: Vec<(usize, bool)> = full.iter().map(|&id| (id, false)).collect();
        for &id in shallow.difference(&full) {
            selected.push((id, true));
        }
        selected.sort_unstable_by(|&(a, _), &(b, _)| sources[a].path.cmp(&sources[b].path));
        Ok(selected)
    }

    fn dependencies(&self, sources: &[ScriptSource], id: usize) -> Result<Dependencies, String> {
        let source = &sources[id];
        let program = hiraku_script::parse_program(&source.source).map_err(|errors| {
            let mut map = hiraku_script::SourceMap::new();
            map.insert(&source.path, &source.source);
            let diagnostics: Vec<_> = errors
                .iter()
                .map(|error| error.diagnostic(hiraku_script::SourceId::new(&source.path)))
                .collect();
            hiraku_script::render_diagnostics(
                &diagnostics,
                &map,
                hiraku_script::RenderOptions::terminal(),
            )
        })?;
        let facts = SourceReferences::collect(&program, "story.call")
            .map_err(|error| format!("{}: {error}", source.path))?;
        let origin_module = &self.units[id].module_name;
        let mut modules = BTreeSet::new();
        for (anchor, segments) in &facts.module_refs {
            if let Some(target_id) = self.resolve_at_module(origin_module, *anchor, segments) {
                modules.insert(target_id);
            }
        }
        let mut shallow_modules = BTreeSet::new();
        for (anchor, segments) in &facts.shallow_module_refs {
            if let Some(target_id) = self.resolve_at_module(origin_module, *anchor, segments) {
                shallow_modules.insert(target_id);
            }
        }
        let mut dynamic_call = false;
        for (callee, arg) in &facts.module_calls {
            if callee == "story.call" {
                match arg {
                    Some((anchor, segments)) => {
                        if let Some(target_id) =
                            self.resolve_at_module(origin_module, *anchor, segments)
                        {
                            modules.insert(target_id);
                        }
                    }
                    None => {
                        dynamic_call = true;
                    }
                }
            }
        }
        let mut modules: Vec<_> = modules.into_iter().collect();
        modules.sort_unstable_by(|&a, &b| sources[b].path.cmp(&sources[a].path));
        let mut shallow_modules: Vec<_> = shallow_modules.into_iter().collect();
        shallow_modules.sort_unstable_by(|&a, &b| sources[b].path.cmp(&sources[a].path));
        Ok(Dependencies {
            modules,
            shallow_modules,
            dynamic_call,
        })
    }
}
