//! One immutable script snapshot per VFS and package root. Only linked entry
//! groups are evictable; recompiling one always sees the same source versions.
use super::{StoryProgram, index::StoryIndex, story_entry};
use crate::{
    script::{
        bytecode_bundle::{
            BYTECODE_BUNDLE_PATH, LoadedBytecodeBundle, load_bytecode_bundle_with_modules,
        },
        custom_modules::CustomNativeModules,
        ui::UiContext,
        ui_contracts::{is_ui_module_source, ui_stub_for_story_module},
        ui_vm::UiProjectSources,
    },
    vfs::HdpVfs,
};
use hiraku_script::{CompiledProject, ProjectError, ScriptSource};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{Arc, Mutex, OnceLock},
};

#[derive(Default)]
pub(crate) struct ProjectCatalogs(Mutex<BTreeMap<String, Arc<ProjectCatalog>>>);

impl ProjectCatalogs {
    /// Hydrates and caches the `ProjectCatalog` for `snapshot.root_prefix` directly from an
    /// already-captured [`crate::vfs::VfsCompileSnapshot`] without performing any additional VFS
    /// directory listings or file reads.
    pub(crate) fn seed_from_compile_snapshot(
        &self,
        snapshot: &crate::vfs::VfsCompileSnapshot,
    ) -> Result<(), String> {
        let project = read_catalog_from_snapshot(snapshot)?;
        let mut catalogs = self.0.lock().unwrap_or_else(|e| e.into_inner());
        catalogs.insert(snapshot.root_prefix.clone(), project);
        Ok(())
    }
}

impl std::fmt::Debug for ProjectCatalogs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProjectCatalogs").finish_non_exhaustive()
    }
}

struct ProjectCatalog {
    sources: Vec<ScriptSource>,
    story: StoryIndex,
    precompiled: Option<Arc<LoadedBytecodeBundle>>,
    entries: Mutex<VecDeque<(String, EntrySlot)>>,
    ui_entries: Mutex<BTreeMap<String, Arc<UiProjectSources>>>,
    full: OnceLock<Result<CompiledProject, String>>,
}

fn root(path: &str) -> &str {
    path.strip_prefix("hdp://")
        .and_then(|rest| rest.find('/'))
        .map_or("", |slash| &path[.."hdp://".len() + slash + 1])
}

fn read_sources(vfs: &HdpVfs, root: &str) -> Result<Vec<ScriptSource>, String> {
    let files = vfs
        .list_files_with_suffix(root, ".hks")
        .map_err(|error| error.to_string())?;
    let mut sources = Vec::with_capacity(files.len());
    for path in files {
        let source = vfs.read_text(&path).map_err(|error| error.to_string())?;
        sources.push(ScriptSource {
            path,
            namespace: None,
            source,
        });
    }
    sources.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    Ok(sources)
}

/// Every `.hks` source of the project containing `entry`, in path order.
pub(crate) fn project_sources(vfs: &HdpVfs, entry: &str) -> Result<Vec<ScriptSource>, String> {
    read_sources(vfs, root(entry))
}

type EntrySlot = Arc<OnceLock<Result<StoryProgram, String>>>;

fn catalog(vfs: &HdpVfs, path: &str) -> Result<Arc<ProjectCatalog>, String> {
    let explicit_root = root(path);
    let fallback_root;
    let root = if explicit_root.is_empty() && hiraku_ui::parse_component_ref(path).is_some() {
        if let Ok(startup) = vfs.load_startup_script_path() {
            let startup_root = root(&startup);
            if !startup_root.is_empty()
                && (vfs.exists(&format!("{startup_root}{BYTECODE_BUNDLE_PATH}"))
                    || vfs.list_files_with_suffix(startup_root, ".hks").is_ok())
            {
                fallback_root = startup_root.to_owned();
                fallback_root.as_str()
            } else {
                ""
            }
        } else {
            ""
        }
    } else {
        explicit_root
    };
    let mut catalogs = vfs.scripts.0.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(project) = catalogs.get(root) {
        return Ok(project.clone());
    }
    let project = read_catalog(vfs, root)?;
    catalogs.insert(root.to_owned(), project.clone());
    Ok(project)
}

fn read_catalog_from_snapshot(
    snapshot: &crate::vfs::VfsCompileSnapshot,
) -> Result<Arc<ProjectCatalog>, String> {
    if let Some(bytes) = snapshot.bundle_bytes.as_deref() {
        let precompiled = Arc::new(load_bytecode_bundle_with_modules(
            bytes,
            &snapshot.root_prefix,
            &CustomNativeModules::default(),
        )?);
        let story = StoryIndex::new(&[])?;
        return Ok(Arc::new(ProjectCatalog {
            sources: Vec::new(),
            story,
            precompiled: Some(precompiled),
            entries: Default::default(),
            ui_entries: Default::default(),
            full: OnceLock::new(),
        }));
    }
    let mut sources = Vec::with_capacity(snapshot.hks_files.len());
    for (path, bytes) in &snapshot.hks_files {
        let source = std::str::from_utf8(bytes)
            .map_err(|err| format!("file is not valid UTF-8 (`{path}`): {err}"))?
            .to_owned();
        sources.push(ScriptSource {
            path: path.clone(),
            namespace: None,
            source,
        });
    }
    sources.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    let story = StoryIndex::new(&sources)?;
    Ok(Arc::new(ProjectCatalog {
        sources,
        story,
        precompiled: None,
        entries: Default::default(),
        ui_entries: Default::default(),
        full: OnceLock::new(),
    }))
}

fn read_catalog(vfs: &HdpVfs, root: &str) -> Result<Arc<ProjectCatalog>, String> {
    let bundle_path = format!("{root}{BYTECODE_BUNDLE_PATH}");
    if vfs.exists(&bundle_path) {
        let bytes = vfs.read_bytes(&bundle_path).map_err(|error| error.to_string())?;
        let precompiled = Arc::new(load_bytecode_bundle_with_modules(
            &bytes,
            root,
            vfs.custom_modules(),
        )?);
        let story = StoryIndex::new(&[])?;
        return Ok(Arc::new(ProjectCatalog {
            sources: Vec::new(),
            story,
            precompiled: Some(precompiled),
            entries: Default::default(),
            ui_entries: Default::default(),
            full: OnceLock::new(),
        }));
    }
    let sources = read_sources(vfs, root)?;
    let story = StoryIndex::new(&sources)?;
    Ok(Arc::new(ProjectCatalog {
        sources,
        story,
        precompiled: None,
        entries: Default::default(),
        ui_entries: Default::default(),
        full: OnceLock::new(),
    }))
}

impl ProjectCatalog {
    fn diagnostics(&self, errors: Vec<ProjectError>) -> String {
        let mut map = hiraku_script::SourceMap::new();
        let mut diagnostics = Vec::with_capacity(errors.len());
        for error in errors {
            let id = hiraku_script::SourceId::new(&error.path);
            if map.get(&id).is_none()
                && let Ok(i) = self
                    .sources
                    .binary_search_by(|s| s.path.cmp(&error.path))
            {
                map.insert(&error.path, &self.sources[i].source);
            }
            diagnostics.push(error.error.diagnostic(id));
        }
        hiraku_script::render_diagnostics(
            &diagnostics,
            &map,
            hiraku_script::RenderOptions::terminal(),
        )
    }

    fn structured_diagnostics(
        &self,
        errors: &[ProjectError],
    ) -> Vec<crate::runtime_control::RuntimeDiagnostic> {
        errors
            .iter()
            .map(|error| {
                let id = hiraku_script::SourceId::new(&error.path);
                let diag = error.error.diagnostic(id);
                let span = diag.labels.first().map(|label| label.span.clone());
                let (line, column) = span
                    .as_ref()
                    .and_then(|span| {
                        self.sources
                            .binary_search_by(|s| s.path.cmp(&error.path))
                            .ok()
                            .map(|idx| line_and_column(&self.sources[idx].source, span.start))
                    })
                    .map_or((None, None), |(l, c)| (Some(l), Some(c)));
                crate::runtime_control::RuntimeDiagnostic {
                    path: error.path.clone(),
                    span,
                    line,
                    column,
                    message: diag.message,
                }
            })
            .collect()
    }

    fn compile(
        &self,
        vfs: &HdpVfs,
        entry: &str,
        libraries: &[String],
    ) -> Result<StoryProgram, String> {
        if let Some(bundle) = &self.precompiled {
            return bundle.story_entry(entry);
        }
        let selected = self.story.sources_for(&self.sources, entry, libraries)?;
        let sources = selected
            .into_iter()
            .map(|(i, stub_only)| {
                if stub_only {
                    ui_stub_for_story_module(&self.sources[i])
                } else {
                    self.sources[i].clone()
                }
            })
            .collect();
        let project = super::compile_library_project_checked_with_modules(sources, vfs.custom_modules())
            .map_err(|errors| self.diagnostics(errors))?;
        story_entry(&project, entry)
    }

    fn compile_detailed(
        &self,
        vfs: &HdpVfs,
        entry: &str,
    ) -> Result<StoryProgram, (String, Vec<crate::runtime_control::RuntimeDiagnostic>)> {
        if let Some(bundle) = &self.precompiled {
            return bundle.story_entry(entry).map_err(|err| {
                let diag = crate::runtime_control::RuntimeDiagnostic {
                    path: entry.to_string(),
                    span: None,
                    line: None,
                    column: None,
                    message: err.clone(),
                };
                (err, vec![diag])
            });
        }
        let selected = self
            .story
            .sources_for(&self.sources, entry, &[])
            .map_err(|err| {
                let mut structured = Vec::new();
                for src in &self.sources {
                    if src.path == entry || err.contains(&src.path) {
                        if let Err(parse_errors) = hiraku_script::parse_program(&src.source) {
                            for parse_err in parse_errors {
                                let span = parse_err.span.range();
                                let (line, column) = line_and_column(&src.source, span.start);
                                structured.push(crate::runtime_control::RuntimeDiagnostic {
                                    path: src.path.clone(),
                                    span: Some(span),
                                    line: Some(line),
                                    column: Some(column),
                                    message: parse_err.message,
                                });
                            }
                        }
                    }
                }
                if structured.is_empty() {
                    structured.push(crate::runtime_control::RuntimeDiagnostic {
                        path: entry.to_string(),
                        span: None,
                        line: None,
                        column: None,
                        message: err.clone(),
                    });
                }
                (err, structured)
            })?;
        let sources = selected
            .into_iter()
            .map(|(i, stub_only)| {
                if stub_only {
                    ui_stub_for_story_module(&self.sources[i])
                } else {
                    self.sources[i].clone()
                }
            })
            .collect();
        let project =
            super::compile_library_project_checked_with_modules(sources, vfs.custom_modules())
                .map_err(|errors| {
            let structured = self.structured_diagnostics(&errors);
            let rendered = self.diagnostics(errors);
            (rendered, structured)
        })?;
        story_entry(&project, entry).map_err(|err| {
            let diag = crate::runtime_control::RuntimeDiagnostic {
                path: entry.to_string(),
                span: None,
                line: None,
                column: None,
                message: err.clone(),
            };
            (err, vec![diag])
        })
    }

    fn entry_slot(&self, entry: &str) -> EntrySlot {
        const KEPT_ENTRIES: usize = 3;
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let pair = if let Some(i) = entries.iter().position(|(path, _)| path == entry) {
            entries.remove(i).expect("located entry")
        } else {
            if entries.len() == KEPT_ENTRIES {
                entries.pop_front();
            }
            (entry.to_owned(), Arc::new(OnceLock::new()))
        };
        let slot = Arc::clone(&pair.1);
        entries.push_back(pair);
        slot
    }

    fn build_ui_project_sources(&self, component_ref: &str) -> Result<Arc<UiProjectSources>, String> {
        let (entry_path, entry_function) =
            if let Some((module, func)) = hiraku_ui::parse_component_ref(component_ref) {
                let id = self
                    .story
                    .path_for_module(module)
                    .ok_or_else(|| format!("UI component module `{module}` is missing"))?;
                (self.sources[id].path.clone(), Some(func.to_owned()))
            } else {
                let resolved_path = if self.sources.iter().any(|s| s.path == component_ref) {
                    component_ref.to_owned()
                } else if let Ok(module) =
                    hiraku_script::project::canonical_module_name(component_ref)
                    && let Some(id) = self.story.path_for_module(&module)
                {
                    self.sources[id].path.clone()
                } else {
                    return Err(format!("UI component `{component_ref}` is missing"));
                };
                (resolved_path, None)
            };

        // Include embedded UI prelude + profile prelude, plus the exact
        // transitive `@` dependency closure of `entry_path`. Non-UI story
        // modules in the closure are replaced with empty module stubs so
        // `story.goto(@...)` inside UI `.onClick` callbacks resolves cleanly.
        let selected = self.story.ui_sources_for(&self.sources, &entry_path)?;
        let mut sources = vec![
            crate::script::stdlib::ui_types_source(crate::authoring::ScriptDomain::Ui),
            crate::script::ui_vm::ui_stdlib_source(),
            crate::script::stdlib::profile_source(crate::authoring::ScriptDomain::Ui),
        ];
        let mut namespaces = BTreeSet::new();
        for (id, stub_only) in selected {
            let src = &self.sources[id];
            if let Ok(mod_name) = hiraku_script::project::canonical_module_name(&src.path) {
                namespaces.insert(Arc::<str>::from(mod_name));
            }
            if stub_only {
                if is_ui_module_source(&src.source) {
                    sources.push(crate::script::ui_contracts::story_stub_for_ui_module(src));
                } else {
                    sources.push(ui_stub_for_story_module(src));
                }
            } else if src.path == entry_path
                || is_ui_module_source(&src.source)
                || crate::script::ui_contracts::is_ui_compatible_declaration_module(&src.source)
            {
                sources.push(src.clone());
            } else {
                sources.push(ui_stub_for_story_module(src));
            }
        }
        Ok(Arc::new(UiProjectSources {
            entry_path,
            entry_function,
            sources,
            namespaces,
        }))
    }
}

pub(crate) fn compile_story_program(vfs: &HdpVfs, entry: &str) -> Result<StoryProgram, String> {
    let project = catalog(vfs, entry)?;
    let slot = project.entry_slot(entry);
    if root(entry).is_empty() && slot.get().is_some_and(Result::is_err) {
        let mut catalogs = vfs.scripts.0.lock().unwrap_or_else(|e| e.into_inner());
        let current = catalogs.get_mut("").expect("catalog already acquired");
        if Arc::ptr_eq(current, &project) {
            let fresh = read_catalog(vfs, "")?;
            let result = fresh
                .entry_slot(entry)
                .get_or_init(|| fresh.compile(vfs, entry, &[]))
                .clone()?;
            *current = fresh;
            return Ok(result);
        }
        let current = current.clone();
        drop(catalogs);
        return current
            .entry_slot(entry)
            .get_or_init(|| current.compile(vfs, entry, &[]))
            .clone();
    }
    slot.get_or_init(|| project.compile(vfs, entry, &[])).clone()
}

pub(crate) fn compile_story_program_detailed(
    vfs: &HdpVfs,
    entry: &str,
) -> Result<StoryProgram, (String, Vec<crate::runtime_control::RuntimeDiagnostic>)> {
    let project = catalog(vfs, entry).map_err(|err| {
        let diag = crate::runtime_control::RuntimeDiagnostic {
            path: entry.to_string(),
            span: None,
            line: None,
            column: None,
            message: err.clone(),
        };
        (err, vec![diag])
    })?;
    project.compile_detailed(vfs, entry)
}

fn line_and_column(source: &str, byte_offset: usize) -> (usize, usize) {
    let clamped = byte_offset.min(source.len());
    let prefix = &source[..clamped];
    let line = prefix.bytes().filter(|&b| b == b'\n').count() + 1;
    let col = prefix
        .rsplit_once('\n')
        .map_or(prefix.chars().count(), |(_, tail)| tail.chars().count())
        + 1;
    (line, col)
}

pub(crate) fn compile_story_program_beside(
    vfs: &HdpVfs,
    entry: &str,
    libraries: &[String],
) -> Result<StoryProgram, String> {
    let project = catalog(vfs, entry)?;
    let key = std::iter::once(entry)
        .chain(libraries.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join("\n");
    project
        .entry_slot(&key)
        .get_or_init(|| project.compile(vfs, entry, libraries))
        .clone()
}

pub(crate) fn ui_project_sources(
    vfs: &HdpVfs,
    component_ref: &str,
) -> Result<Arc<UiProjectSources>, String> {
    let project = catalog(vfs, component_ref)?;
    if let Some(cached) = project
        .ui_entries
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(component_ref)
        .cloned()
    {
        return Ok(cached);
    }
    let built = project.build_ui_project_sources(component_ref)?;
    project
        .ui_entries
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(component_ref.to_owned(), built.clone());
    Ok(built)
}

pub(crate) fn precompiled_ui_document(
    vfs: &HdpVfs,
    component_ref: &str,
    values: &UiContext,
) -> Result<Option<(String, Arc<hiraku_ui::UiDocument>)>, String> {
    let project = catalog(vfs, component_ref)?;
    let Some(bundle) = &project.precompiled else {
        return Ok(None);
    };
    bundle.hydrate_ui_document(component_ref, values).map(Some)
}

pub(crate) fn compile_full_story_program(
    vfs: &HdpVfs,
    entry: &str,
) -> Result<StoryProgram, String> {
    let project = catalog(vfs, entry)?;
    if let Some(bundle) = &project.precompiled {
        return bundle.story_entry(entry);
    }
    let full = project.full.get_or_init(|| {
        super::compile_library_project_checked_with_modules(
            project.sources.clone(),
            vfs.custom_modules(),
        )
        .map_err(|errors| project.diagnostics(errors))
    });
    story_entry(full.as_ref().map_err(String::clone)?, entry)
}

/// Offline authoring is intentionally strict even for unreachable chapters.
pub(crate) fn validate_full_story_project(vfs: &HdpVfs, entry: &str) -> Result<(), String> {
    super::compile_sources_with_modules(read_sources(vfs, root(entry))?, entry, vfs.custom_modules())
        .map(|_| ())
}
