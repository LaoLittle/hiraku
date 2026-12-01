//! Index one immutable source snapshot. Only a referenced document (or a
//! replacement of a referenced role) needs declaration metadata resolved.
use super::*;
use crate::authoring::{ScriptDomain, script_domain};
use crate::script::{project, ui_vm::{self, UiProjectSources}};
use hiraku_script::Program;
use std::sync::LazyLock;

type Errors = Vec<ProjectError>;

static UI_API: LazyLock<(BuiltinManifest, [ScriptSource; 2])> = LazyLock::new(|| {
    let (manifest, widgets) = ui_vm::authoring_api();
    (manifest, [widgets, crate::script::stdlib::profile_source(ScriptDomain::Ui)])
});

struct Unit {
    imports: Vec<(String, bool)>,
    namespace: Option<Arc<str>>,
    declares_result: bool,
    entry: Option<String>,
}

#[derive(Default)]
pub(in crate::script) struct RuntimeUiContracts {
    ui_paths: BTreeMap<String, usize>,
    units: BTreeMap<usize, Unit>,
    libraries: BTreeMap<String, Vec<usize>>,
    errors: BTreeMap<usize, Errors>,
    declarations: UiContracts,
    resolved: BTreeMap<usize, Arc<FunctionContract>>,
    neutral: BTreeMap<usize, bool>,
    projects: std::collections::VecDeque<(usize, Arc<UiProjectSources>)>,
}

impl RuntimeUiContracts {
    /// Story declarations are supplied by the story index's parse visitor.
    pub(in crate::script) fn new(sources: &[ScriptSource]) -> Self {
        let mut index = Self::default();
        for (id, source) in sources.iter().enumerate() {
            if script_domain(&source.path) == Some(ScriptDomain::Ui) {
                if index.ui_paths.insert(source.path.clone(), id).is_some() {
                    index.errors.entry(id).or_default().push(error(&source.path, "duplicate script path", None));
                }
                index.parse(id, source);
            }
        }
        index
    }

    pub(in crate::script) fn record_story(&mut self, id: usize, source: &ScriptSource, parsed: &Program) {
        if !self.ui_paths.is_empty() { self.record(id, source, parsed); }
    }

    fn parse(&mut self, id: usize, source: &ScriptSource) {
        match hiraku_script::parse_program(&source.source) {
            Ok(parsed) => self.record(id, source, &parsed),
            Err(failures) => self.errors.entry(id).or_default().extend(failures.into_iter()
                .map(|failure| error(&source.path, failure.message, Some(failure.span)))),
        }
    }

    fn record(&mut self, id: usize, source: &ScriptSource, parsed: &Program) {
        walk_statements(&parsed.statements, &mut |expression| self.declarations.collect_call(&source.path, expression));
        let namespace = source.namespace.as_deref().or_else(|| parsed.module.as_ref().map(|module| module.name.as_str()));
        if let Some(name) = namespace { self.libraries.entry(name.to_owned()).or_default().push(id); }
        let mut entries = parsed.statements.iter().filter_map(|statement| {
            let Stmt::Function { name, attributes, exported, .. } = statement else { return None };
            attributes.iter().find(|attribute| attribute.name == "ui").map(|attribute| (name, attribute.span, *exported))
        });
        let first = entries.next();
        if let Some((_, span, false)) = first {
            self.errors.entry(id).or_default().push(error(&source.path, "@ui entry must be declared global", Some(span)));
        }
        if let Some((_, span, _)) = entries.next() {
            self.errors.entry(id).or_default().push(error(&source.path, "a UI document may declare only one @ui entry", Some(span)));
        }
        if namespace.is_none() && script_domain(&source.path) != Some(ScriptDomain::Ui) { return; }
        let declares_result = parsed.statements.iter().any(|statement| matches!(statement,
            Stmt::Struct { name, .. } | Stmt::Enum { name, .. } | Stmt::TypeAlias { name, .. } if name == "Result"));
        let imports = parsed.statements.iter().filter_map(|statement| match statement {
            Stmt::Import { path, wildcard, .. } => Some((path.join("."), *wildcard)), _ => None,
        }).collect();
        self.units.insert(id, Unit { imports, namespace: namespace.map(Arc::from), declares_result, entry: first.map(|(name, _, _)| name.clone()) });
    }

    /// The same module/member import rule as the compiler: `import a.b` can
    /// name module `a.b`, or an exported member of `a` if no exact module exists.
    fn closure(&self, sources: &[ScriptSource], entry: usize) -> Result<BTreeSet<usize>, Errors> {
        let mut selected = BTreeSet::from([entry]);
        let mut pending = vec![entry];
        while let Some(id) = pending.pop() {
            if let Some(errors) = self.errors.get(&id) { return Err(errors.clone()); }
            for (import, wildcard) in &self.units[&id].imports {
                let Some((owners, _)) = hiraku_script::project::import_owner(&self.libraries, import, *wildcard)
                    else { continue }; // compiler diagnoses missing imports
                let [owner] = owners.as_slice() else {
                    return Err(vec![error(&sources[id].path, format!("ambiguous import `{import}`: duplicate library module"), None)]);
                };
                if selected.insert(*owner) { pending.push(*owner); }
            }
        }
        Ok(selected)
    }

    fn metadata(&mut self, sources: &[ScriptSource], id: usize) -> Result<Option<Arc<FunctionContract>>, Errors> {
        if let Some(cached) = self.resolved.get(&id) { return Ok(Some(cached.clone())); }
        if let Some(errors) = self.errors.get(&id) { return Err(errors.clone()); }
        let unit = &self.units[&id];
        if unit.namespace.is_some() || !unit.declares_result { return Ok(None); }
        let selected = self.closure(sources, id)?;
        let mut inputs: Vec<_> = selected.iter().map(|&id| &sources[id]).collect();
        for library in &UI_API.1 {
            if !inputs.iter().any(|source| source.path == library.path) { inputs.push(library); }
        }
        let metadata = hiraku_script::project::resolve_project_metadata_borrowed(&inputs, &UI_API.0)?;
        let path = &sources[id].path;
        let contract = if let Some(entry) = &unit.entry {
            let signature = metadata.function_signature(path, entry).ok_or_else(|| vec![error(path, "UI entry declaration is missing", None)])?;
            if signature.receiver.is_some() || signature.variadic.is_some() || !matches!(signature.parameters.as_slice(), [ScriptType::Record(_)]) {
                return Err(vec![error(path, "@ui entry requires exactly one structural record argument", None)]);
            }
            metadata.function_contract_with_result(path, entry, "Result")
        } else {
            metadata.type_contract(path, "Result")
        }.map_err(|failure| vec![error(path, format!("invalid UI boundary contract: {failure}"), None)])?;
        let contract = Arc::new(contract);
        self.resolved.insert(id, contract.clone());
        Ok(Some(contract))
    }

    fn contracts_for(&mut self, sources: &[ScriptSource], selected: &[usize], mut components: BTreeSet<usize>) -> Result<UiContracts, Errors> {
        let mut contracts = UiContracts::default();
        let mut roles = BTreeSet::new();
        for &id in selected {
            if let Some(errors) = self.errors.get(&id) { return Err(errors.clone()); }
            let caller = &sources[id].path;
            let Some(calls) = self.declarations.calls.get(caller) else { continue };
            roles.extend(calls.bound_roles.iter().copied());
            for (_, target) in &calls.targets {
                match target {
                    UiTarget::Role(role) => { roles.insert(*role); }
                    UiTarget::Component(path) => {
                        if let Some(&id) = self.ui_paths.get(&component_path(caller, path)) { components.insert(id); }
                    }
                }
            }
            contracts.calls.insert(caller.clone(), calls.clone());
        }
        for role in roles {
            if let Some(bindings) = self.declarations.roles.get(&role) {
                components.extend(bindings.keys().filter_map(|path| self.ui_paths.get(path)).copied());
                contracts.roles.insert(role, bindings.clone());
            }
        }
        for id in components {
            if let Some(component) = self.metadata(sources, id)? {
                let path = &sources[id].path;
                if self.units[&id].entry.is_none() { contracts.implicit_inputs.insert(path.clone()); }
                contracts.components.insert(path.clone(), component);
            }
        }
        contracts.validate_role_contracts()?;
        Ok(contracts)
    }

    pub(in crate::script) fn from_sources(sources: &[ScriptSource]) -> Self {
        let mut index = Self::new(sources);
        if index.ui_paths.is_empty() { return index; }
        for (id, source) in sources.iter().enumerate() {
            if script_domain(&source.path) != Some(ScriptDomain::Ui) { index.parse(id, source); }
        }
        index
    }

    pub(super) fn prepare_full(sources: &[ScriptSource]) -> Result<UiContracts, Errors> {
        let mut index = Self::from_sources(sources);
        if index.ui_paths.is_empty() { return Ok(UiContracts::default()); }
        let mut errors: Vec<_> = std::mem::take(&mut index.errors).into_values().flatten().collect();
        for (name, owners) in &index.libraries {
            for &id in owners.iter().skip(1) {
                errors.push(error(&sources[id].path, format!("duplicate library module `{name}`"), None));
            }
            for library in &UI_API.1 {
                if library.namespace.as_ref() == Some(name) && sources[owners[0]].path != library.path {
                    errors.push(error(&sources[owners[0]].path, format!("duplicate library module `{name}`"), None));
                }
            }
        }
        if !errors.is_empty() { return Err(errors); }
        let components = index.ui_paths.values().copied().collect();
        index.contracts_for(sources, &(0..sources.len()).collect::<Vec<_>>(), components)
    }

    pub(in crate::script) fn story_manifest(&mut self, sources: &[ScriptSource], selected: &[usize], manifest: BuiltinManifest) -> Result<BuiltinManifest, Errors> {
        self.contracts_for(sources, selected, BTreeSet::new())?.manifest(manifest, ScriptDomain::Story)
    }

    pub(in crate::script) fn ui_project_sources(&mut self, sources: &[ScriptSource], path: &str) -> Result<Arc<UiProjectSources>, String> {
        const KEPT_UI_PROJECTS: usize = 12;
        let &entry = self.ui_paths.get(path).ok_or_else(|| format!("UI entry `{path}` is missing"))?;
        if let Some(index) = self.projects.iter().position(|(id, _)| *id == entry) {
            let pair = self.projects.remove(index).expect("located cached UI project");
            let cached = pair.1.clone();
            self.projects.push_back(pair);
            return Ok(cached);
        }
        let selected: Vec<_> = self.closure(sources, entry).map_err(ui_vm::project_error_text)?.into_iter().collect();
        if self.units[&entry].namespace.is_some() { return Err(format!("UI entry `{path}` is a library module")); }
        // A Story library must be neutral in the Story domain *before* it is
        // linked in a UI program. Never grant it UI authority to test neutrality.
        let story: Vec<_> = selected.iter().copied().filter(|&id| script_domain(&sources[id].path) == Some(ScriptDomain::Story)).collect();
        if story.iter().any(|id| !self.neutral.contains_key(id)) {
            let manifest = self.story_manifest(sources, &story, crate::script::capabilities::story_manifest()).map_err(ui_vm::project_error_text)?;
            let inputs = story.iter().map(|&id| sources[id].clone()).collect();
            let compiled = project::compile_library_project_with_manifest(inputs, None, &manifest).map_err(ui_vm::project_error_text)?;
            for &id in &story {
                let module = &compiled.program.modules[compiled.paths[&sources[id].path].0 as usize];
                self.neutral.insert(id, module.name.is_some() && module.neutral);
            }
        }
        if let Some(id) = story.iter().find(|id| !self.neutral[*id]) {
            return Err(format!("UI entry `{path}` cannot import non-neutral Story library `{}`", sources[*id].path));
        }
        let contracts = self.contracts_for(sources, &selected, BTreeSet::from([entry])).map_err(ui_vm::project_error_text)?;
        let namespaces = selected.iter().filter_map(|id| self.units[id].namespace.clone()).collect();
        let inputs = UI_API.1.iter().cloned().chain(selected.into_iter().map(|id| sources[id].clone())).collect();
        let project = Arc::new(UiProjectSources { sources: inputs, contracts, namespaces });
        if self.projects.len() == KEPT_UI_PROJECTS {
            self.projects.pop_front();
        }
        self.projects.push_back((entry, project.clone()));
        Ok(project)
    }
}
