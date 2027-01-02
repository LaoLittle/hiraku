//! Story entry points share a statically checked set of script modules.
use super::{
    capabilities::{story_manifest, story_manifest_with_modules},
    custom_modules::CustomNativeModules,
    execution_runtime::ExecutionRuntimeError,
    ui_contracts::{is_ui_module_source, story_stub_for_ui_module},
};
use hiraku_script::{Bytecode, LinkedProgram, ModuleId, ScriptSource};

mod catalog;
pub(crate) mod index;
pub(crate) use catalog::{
    ProjectCatalogs, compile_full_story_program, compile_story_program,
    compile_story_program_beside, compile_story_program_detailed, precompiled_ui_document,
    project_sources, ui_project_sources, validate_full_story_project,
};

#[derive(Clone, Debug)]
pub(crate) enum StoryProgram {
    Single(Bytecode),
    Project {
        program: LinkedProgram,
        entry: ModuleId,
    },
}

impl From<Bytecode> for StoryProgram {
    fn from(code: Bytecode) -> Self {
        Self::Single(code)
    }
}

impl StoryProgram {
    pub(crate) fn for_path(&self, path: &str) -> Option<Self> {
        let Self::Project { program, entry } = self else {
            return None;
        };
        let module = program.modules.get(entry.0 as usize)?;
        let source_path = module.bytecode.debug.source.as_ref()?.path.as_str();
        if source_path == path {
            return Some(self.clone());
        }
        let same_root = package_root(source_path) == package_root(path);
        let matches = same_root
            && module.name.as_deref().is_some_and(|name| {
                hiraku_script::project::canonical_module_name(path).as_deref() == Ok(name)
            });
        matches.then(|| self.clone())
    }

    pub(super) fn link(self) -> Result<(LinkedProgram, ModuleId), ExecutionRuntimeError> {
        self.link_with_manifest(&story_manifest())
    }

    pub(super) fn link_with_manifest(
        self,
        manifest: &hiraku_script::BuiltinManifest,
    ) -> Result<(LinkedProgram, ModuleId), ExecutionRuntimeError> {
        match self {
            Self::Single(code) => {
                let mut policy = hiraku_script::LinkPolicy::default();
                for capability in crate::authoring::ScriptDomain::Story.capabilities() {
                    policy.grant(ModuleId(0), *capability);
                }
                policy.grant(ModuleId(1), super::stdlib::DIALOGUE_CAPABILITY);
                policy.grant(ModuleId(1), super::stdlib::ACTOR_CAPABILITY);
                let library = super::stdlib::dialogue_bytecode(&code.symbols);
                Ok((
                    hiraku_script::link_named_modules_with_policy(
                        vec![(None, code), (None, library)],
                        manifest,
                        &policy,
                    )
                    .map_err(ExecutionRuntimeError::Link)?,
                    ModuleId(0),
                ))
            }
            Self::Project { program, entry } => {
                program
                    .modules
                    .get(entry.0 as usize)
                    .ok_or(hiraku_script::VmError::ProgramFingerprintMismatch)?;
                Ok((program, entry))
            }
        }
    }
}

fn package_root(path: &str) -> &str {
    path.strip_prefix("hdp://")
        .and_then(|rest| rest.find('/'))
        .map_or("", |slash| &path[.."hdp://".len() + slash + 1])
}

#[cfg(test)]
fn compile_sources(sources: Vec<ScriptSource>, entry: &str) -> Result<StoryProgram, String> {
    compile_sources_with_modules(sources, entry, &CustomNativeModules::default())
}

fn compile_sources_with_modules(
    sources: Vec<ScriptSource>,
    entry: &str,
    modules: &CustomNativeModules,
) -> Result<StoryProgram, String> {
    let project = compile_library_project_with_modules(
        sources,
        hiraku_script::RenderOptions::terminal(),
        modules,
    )?;
    story_entry(&project, entry)
}

fn story_entry(
    project: &hiraku_script::CompiledProject,
    entry: &str,
) -> Result<StoryProgram, String> {
    let entry = project
        .paths
        .get(entry)
        .or_else(|| project.modules.get(entry))
        .or_else(|| {
            hiraku_script::project::canonical_module_name(entry)
                .ok()
                .and_then(|module| project.modules.get(&module))
        })
        .copied()
        .ok_or_else(|| format!("story entry `{entry}` is missing"))?;
    Ok(StoryProgram::Project {
        program: project.program.clone(),
        entry,
    })
}

/// How far to widen a goto's program when the departing session retains
/// values whose code or types the target's own closure lacks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Widening {
    /// The target plus the libraries the departing session links.
    Libraries,
    /// Every project source: legacy checkpoints and anything still unresolved.
    Full,
}

impl Widening {
    pub(crate) fn next(stage: Option<Self>) -> Option<Self> {
        match stage {
            None => Some(Self::Libraries),
            Some(Self::Libraries) => Some(Self::Full),
            Some(Self::Full) => None,
        }
    }

    pub(crate) fn compile(
        self,
        vfs: &crate::vfs::HdpVfs,
        target: &str,
        libraries: &[String],
    ) -> Result<StoryProgram, String> {
        match self {
            Self::Libraries => compile_story_program_beside(vfs, target, libraries),
            Self::Full => compile_full_story_program(vfs, target),
        }
    }
}

#[cfg(test)]
pub(crate) const UNIT_UI_FIXTURE: &str = r#"
    @:context(modal: Modal<Unit, Unit>)
    global fn main() -> UiNode {
        box { button { text("Continue") }.onClick { modal.closer.close(()) } }
    }
"#;

#[cfg(test)]
pub(crate) fn compile_story_fixture(
    path: &str,
    source: &str,
    ui_sources: &[(&str, &str)],
) -> Result<StoryProgram, String> {
    let mut sources = Vec::with_capacity(ui_sources.len() + 1);
    sources.push(ScriptSource {
        path: path.into(),
        namespace: None,
        source: source.into(),
    });
    sources.extend(ui_sources.iter().map(|(component, source)| ScriptSource {
        path: (*component).into(),
        namespace: None,
        source: (*source).into(),
    }));
    compile_sources(sources, path)
}

pub(super) fn compile_library_project(
    sources: Vec<ScriptSource>,
    options: hiraku_script::RenderOptions,
) -> Result<hiraku_script::CompiledProject, String> {
    compile_library_project_with_modules(sources, options, &CustomNativeModules::default())
}

pub(super) fn compile_library_project_with_modules(
    sources: Vec<ScriptSource>,
    options: hiraku_script::RenderOptions,
    modules: &CustomNativeModules,
) -> Result<hiraku_script::CompiledProject, String> {
    let mut source_map = hiraku_script::SourceMap::new();
    for source in sources.iter().chain(
        [
            super::stdlib::ui_types_source(crate::authoring::ScriptDomain::Story),
            super::stdlib::dialogue_source(),
            super::stdlib::profile_source(crate::authoring::ScriptDomain::Story),
        ]
        .iter(),
    ) {
        let id = hiraku_script::SourceId::new(&source.path);
        if source_map.get(&id).is_none() {
            source_map.insert(&source.path, &source.source);
        }
    }
    compile_library_project_checked_with_modules(sources, modules).map_err(|errors| {
        let diagnostics = errors
            .into_iter()
            .map(|error| {
                error
                    .error
                    .diagnostic(hiraku_script::SourceId::new(error.path))
            })
            .collect::<Vec<_>>();
        hiraku_script::render_diagnostics(&diagnostics, &source_map, options)
    })
}

#[cfg(test)]
pub(crate) fn compile_library_project_checked(
    sources: Vec<ScriptSource>,
) -> Result<hiraku_script::CompiledProject, Vec<hiraku_script::ProjectError>> {
    compile_library_project_with_pass(sources, None)
}

pub(crate) fn compile_library_project_checked_with_modules(
    sources: Vec<ScriptSource>,
    modules: &CustomNativeModules,
) -> Result<hiraku_script::CompiledProject, Vec<hiraku_script::ProjectError>> {
    compile_library_project_with_pass_and_modules(sources, None, modules)
}

pub(crate) fn compile_library_project_with_pass(
    sources: Vec<ScriptSource>,
    pass: Option<&mut dyn hiraku_script::hir::HirPass>,
) -> Result<hiraku_script::CompiledProject, Vec<hiraku_script::ProjectError>> {
    compile_library_project_with_pass_and_modules(sources, pass, &CustomNativeModules::default())
}

pub(crate) fn compile_library_project_with_pass_and_modules(
    sources: Vec<ScriptSource>,
    pass: Option<&mut dyn hiraku_script::hir::HirPass>,
    modules: &CustomNativeModules,
) -> Result<hiraku_script::CompiledProject, Vec<hiraku_script::ProjectError>> {
    let manifest = story_manifest_with_modules(modules);
    let story_sources: Vec<ScriptSource> = sources
        .into_iter()
        .map(|source| {
            if is_ui_module_source(&source.source)
                || super::ui_contracts::is_ui_only_module(&source.source)
            {
                story_stub_for_ui_module(&source)
            } else {
                source
            }
        })
        .collect();
    compile_library_project_with_manifest(story_sources, pass, &manifest)
}

pub(super) fn compile_library_project_with_manifest(
    mut sources: Vec<ScriptSource>,
    pass: Option<&mut dyn hiraku_script::hir::HirPass>,
    manifest: &hiraku_script::BuiltinManifest,
) -> Result<hiraku_script::CompiledProject, Vec<hiraku_script::ProjectError>> {
    for library in [
        super::stdlib::ui_types_source(crate::authoring::ScriptDomain::Story),
        super::stdlib::dialogue_source(),
        super::stdlib::profile_source(crate::authoring::ScriptDomain::Story),
    ] {
        if sources.iter().any(|source| source.path == library.path) {
            return Err(vec![hiraku_script::ProjectError {
                path: library.path,
                error: hiraku_script::CompileError {
                    message: "user source cannot replace an embedded engine library".into(),
                    span: None,
                },
            }]);
        }
        sources.push(library);
    }
    let mut policy = hiraku_script::ProjectLinkPolicy::default();
    for source in &sources {
        for capability in crate::authoring::ScriptDomain::Story.capabilities() {
            policy.grant(&source.path, *capability);
        }
    }
    policy.grant(
        super::stdlib::DIALOGUE_PATH,
        super::stdlib::DIALOGUE_CAPABILITY,
    );
    policy.grant(
        super::stdlib::DIALOGUE_PATH,
        super::stdlib::ACTOR_CAPABILITY,
    );
    if let Some(pass) = pass {
        hiraku_script::compile_project_with_policy_and_hir_pass(sources, manifest, &policy, pass)
    } else {
        hiraku_script::compile_project_with_policy(sources, manifest, &policy)
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod catalog_tests;
