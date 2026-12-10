//! One immutable script snapshot per VFS and package root. Only linked entry
//! groups are evictable; recompiling one always sees the same source versions.
use super::{index::StoryIndex, story_entry, StoryProgram};
use crate::{script::{ui_contracts::RuntimeUiContracts, ui_vm::UiProjectSources}, vfs::HdpVfs};
use hiraku_script::{CompiledProject, ProjectError, ScriptSource};
use std::{collections::{BTreeMap, VecDeque}, sync::{Arc, Mutex, OnceLock}};

#[derive(Default)]
pub(crate) struct ProjectCatalogs(Mutex<BTreeMap<String, Arc<ProjectCatalog>>>);

impl std::fmt::Debug for ProjectCatalogs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProjectCatalogs").finish_non_exhaustive()
    }
}

struct ProjectCatalog {
    sources: Vec<ScriptSource>,
    story: StoryIndex,
    ui: Mutex<RuntimeUiContracts>,
    entries: Mutex<VecDeque<(String, EntrySlot)>>,
    full: OnceLock<Result<CompiledProject, String>>,
}

fn root(path: &str) -> &str {
    path.strip_prefix("hdp://").and_then(|rest| rest.find('/'))
        .map_or("", |slash| &path[.."hdp://".len() + slash + 1])
}

fn read_sources(vfs: &HdpVfs, root: &str) -> Result<Vec<ScriptSource>, String> {
    let files = vfs.list_files_with_suffix(root, ".hks").map_err(|error| error.to_string())?;
    let mut sources = Vec::with_capacity(files.len());
    for path in files {
        let source = vfs.read_text(&path).map_err(|error| error.to_string())?;
        sources.push(ScriptSource { path, namespace: None, source });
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
    let root = root(path);
    let mut catalogs = vfs.scripts.0.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(project) = catalogs.get(root) { return Ok(project.clone()); }
    let project = read_catalog(vfs, root)?;
    catalogs.insert(root.to_owned(), project.clone());
    Ok(project)
}

fn read_catalog(vfs: &HdpVfs, root: &str) -> Result<Arc<ProjectCatalog>, String> {
    let sources = read_sources(vfs, root)?;
    let mut ui = RuntimeUiContracts::new(&sources);
    let story = StoryIndex::new(&sources, |index, parsed| ui.record_story(index, &sources[index], parsed))?;
    Ok(Arc::new(ProjectCatalog {
        sources, story, ui: Mutex::new(ui), entries: Default::default(), full: OnceLock::new(),
    }))
}

impl ProjectCatalog {
    fn diagnostics(&self, errors: Vec<ProjectError>) -> String {
        let mut map = hiraku_script::SourceMap::new();
        let mut diagnostics = Vec::with_capacity(errors.len());
        for error in errors {
            let id = hiraku_script::SourceId::new(&error.path);
            if map.get(&id).is_none() && let Ok(i) = self.sources.binary_search_by(|s| s.path.cmp(&error.path)) {
                map.insert(&error.path, &self.sources[i].source);
            }
            diagnostics.push(error.error.diagnostic(id));
        }
        hiraku_script::render_diagnostics(&diagnostics, &map, hiraku_script::RenderOptions::terminal())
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

    fn compile(&self, vfs: &HdpVfs, entry: &str, libraries: &[String]) -> Result<StoryProgram, String> {
        let selected = self.story.sources_for(&self.sources, entry, libraries, |origin, target| vfs.resolve_path(Some(origin), target))?;
        let manifest = self.ui.lock().unwrap_or_else(|e| e.into_inner())
            .story_manifest(&self.sources, &selected, crate::script::capabilities::story_manifest())
            .map_err(|errors| self.diagnostics(errors))?;
        let sources = selected.into_iter().map(|i| self.sources[i].clone()).collect();
        let project = super::compile_library_project_with_manifest(sources, None, &manifest)
            .map_err(|errors| self.diagnostics(errors))?;
        story_entry(&project, entry)
    }

    fn compile_detailed(
        &self,
        vfs: &HdpVfs,
        entry: &str,
    ) -> Result<StoryProgram, (String, Vec<crate::runtime_control::RuntimeDiagnostic>)> {
        let selected = self
            .story
            .sources_for(&self.sources, entry, &[], |origin, target| {
                vfs.resolve_path(Some(origin), target)
            })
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
        let manifest = self
            .ui
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .story_manifest(&self.sources, &selected, crate::script::capabilities::story_manifest())
            .map_err(|errors| {
                let structured = self.structured_diagnostics(&errors);
                let rendered = self.diagnostics(errors);
                (rendered, structured)
            })?;
        let sources = selected.into_iter().map(|i| self.sources[i].clone()).collect();
        let project = super::compile_library_project_with_manifest(sources, None, &manifest)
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
            if entries.len() == KEPT_ENTRIES { entries.pop_front(); }
            (entry.to_owned(), Arc::new(OnceLock::new()))
        };
        let slot = Arc::clone(&pair.1);
        entries.push_back(pair);
        slot
    }
}

pub(crate) fn compile_story_program(vfs: &HdpVfs, entry: &str) -> Result<StoryProgram, String> {
    let project = catalog(vfs, entry)?;
    let slot = project.entry_slot(entry);
    if root(entry).is_empty() && slot.get().is_some_and(Result::is_err) {
        // Explicit retry of a broken loose source: the author may have just
        // repaired a dependency. Publish the new generation only on success.
        let mut catalogs = vfs.scripts.0.lock().unwrap_or_else(|e| e.into_inner());
        let current = catalogs.get_mut("").expect("catalog already acquired");
        if Arc::ptr_eq(current, &project) {
            let fresh = read_catalog(vfs, "")?;
            let result = fresh.entry_slot(entry).get_or_init(|| fresh.compile(vfs, entry, &[])).clone()?;
            *current = fresh;
            return Ok(result);
        }
        let current = current.clone();
        drop(catalogs);
        return current.entry_slot(entry).get_or_init(|| current.compile(vfs, entry, &[])).clone();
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
/// `entry` linked together with libraries whose code or types the departing
/// session still holds in retained values. Far smaller than the full layout:
/// only the libraries the session actually used, not every chapter.
pub(crate) fn compile_story_program_beside(vfs: &HdpVfs, entry: &str, libraries: &[String]) -> Result<StoryProgram, String> {
    let project = catalog(vfs, entry)?;
    let key = std::iter::once(entry).chain(libraries.iter().map(String::as_str)).collect::<Vec<_>>().join("\n");
    project.entry_slot(&key).get_or_init(|| project.compile(vfs, entry, libraries)).clone()
}

pub(crate) fn ui_project_sources(vfs: &HdpVfs, path: &str) -> Result<Arc<UiProjectSources>, String> {
    let project = catalog(vfs, path)?;
    project.ui.lock().unwrap_or_else(|e| e.into_inner()).ui_project_sources(&project.sources, path)
}

/// Legacy checkpoints and session values carrying program coordinates may
/// require the original full layout. Never re-read mutable files to rebuild it.
pub(crate) fn compile_full_story_program(vfs: &HdpVfs, entry: &str) -> Result<StoryProgram, String> {
    let project = catalog(vfs, entry)?;
    let full = project.full.get_or_init(|| super::compile_library_project_checked(project.sources.clone())
        .map_err(|errors| project.diagnostics(errors)));
    story_entry(full.as_ref().map_err(String::clone)?, entry)
}

/// Offline authoring is intentionally strict even for unreachable chapters.
pub(crate) fn validate_full_story_project(vfs: &HdpVfs, entry: &str) -> Result<(), String> {
    super::compile_sources(read_sources(vfs, root(entry))?, entry).map(|_| ())
}
