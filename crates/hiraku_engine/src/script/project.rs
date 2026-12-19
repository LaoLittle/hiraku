//! Story entry points share a statically checked set of script modules.
use super::{
    capabilities::story_manifest, execution_runtime::ExecutionRuntimeError,
    ui_contracts::{UiRoleSignaturePass, is_ui_module_source, story_stub_for_ui_module},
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
        (module.bytecode.debug.source.as_ref()?.path == path).then(|| self.clone())
    }

    pub(super) fn link(self) -> Result<(LinkedProgram, ModuleId), ExecutionRuntimeError> {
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
                        &story_manifest(),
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

fn compile_sources(sources: Vec<ScriptSource>, entry: &str) -> Result<StoryProgram, String> {
    let project = compile_library_project(sources, hiraku_script::RenderOptions::terminal())?;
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
    global fn main(close: Fn() -> Unit) -> UiNode {
        canvas { button { text("Continue") }.onClick { close() } }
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
    let mut source_map = hiraku_script::SourceMap::new();
    for source in sources.iter().chain(
        [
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
    compile_library_project_checked(sources).map_err(|errors| {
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

pub(crate) fn compile_library_project_checked(
    sources: Vec<ScriptSource>,
) -> Result<hiraku_script::CompiledProject, Vec<hiraku_script::ProjectError>> {
    compile_library_project_with_pass(sources, None)
}

struct ChainedPass<'a> {
    roles: UiRoleSignaturePass,
    inner: Option<&'a mut dyn hiraku_script::hir::HirPass>,
}

impl hiraku_script::hir::HirPass for ChainedPass<'_> {
    fn begin_module(&mut self, path: &str) {
        self.roles.begin_module(path);
        if let Some(inner) = self.inner.as_deref_mut() {
            inner.begin_module(path);
        }
    }

    fn run<'hir>(
        &mut self,
        arena: &'hir hiraku_script::hir::HirArena,
        program: &mut hiraku_script::hir::HirProgram<'hir>,
        manifest: &hiraku_script::BuiltinManifest,
    ) -> Result<(), Vec<hiraku_script::CompileError>> {
        self.roles.run(arena, program, manifest)?;
        if let Some(inner) = self.inner.as_deref_mut() {
            inner.run(arena, program, manifest)?;
        }
        Ok(())
    }
}

pub(crate) fn compile_library_project_with_pass(
    sources: Vec<ScriptSource>,
    pass: Option<&mut dyn hiraku_script::hir::HirPass>,
) -> Result<hiraku_script::CompiledProject, Vec<hiraku_script::ProjectError>> {
    let manifest = story_manifest();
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
    let mut chained = ChainedPass {
        roles: UiRoleSignaturePass,
        inner: pass,
    };
    compile_library_project_with_manifest(story_sources, Some(&mut chained), &manifest)
}

pub(super) fn compile_library_project_with_manifest(
    mut sources: Vec<ScriptSource>,
    pass: Option<&mut dyn hiraku_script::hir::HirPass>,
    manifest: &hiraku_script::BuiltinManifest,
) -> Result<hiraku_script::CompiledProject, Vec<hiraku_script::ProjectError>> {
    for library in [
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
