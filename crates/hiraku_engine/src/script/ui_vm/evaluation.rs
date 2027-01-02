use crate::glossary::TermCatalog;
use crate::script::ui::UiContext;
#[cfg(test)]
use crate::script::ui_vm::evaluate_ui_callback_with_args;
use crate::script::ui_vm::materialization::materialize_screen;
use crate::script::ui_vm::registration::ui_registry;
use crate::script::ui_vm::{
    UI_STDLIB_PATH, UI_STDLIB_SOURCE, UiNodeHandle, UiVmContext, UiVmError, UiVoidCallable,
};
use crate::state::StoredValue;
use crate::texture::TextureCatalog;
use crate::ui::{PropertyComputation, ScreenSpec};
#[cfg(test)]
use crate::ui::{UiCallback, UiEffect};
use hiraku_script::native::{FromHksValue, HksBinding, HksCallable, NativeError, NativeRegistry};
use hiraku_script::{LinkedVm, RenderOptions, ScriptDuration, ScriptType, Value};
use std::collections::BTreeMap;

#[cfg(test)]
pub(crate) fn evaluate_ui_component_named(
    path: &str,
    source: &str,
    values: UiContext,
    textures: &TextureCatalog,
    terms: &TermCatalog,
) -> Result<ScreenSpec, UiVmError> {
    evaluate_ui_component_named_with_args(
        path,
        source,
        values,
        textures,
        terms,
        &[StoredValue::Map(BTreeMap::new())],
    )
}

#[cfg(test)]
pub(crate) fn evaluate_ui_component_named_with_args(
    path: &str,
    source: &str,
    values: UiContext,
    textures: &TextureCatalog,
    terms: &TermCatalog,
    arguments: &[StoredValue],
) -> Result<ScreenSpec, UiVmError> {
    let arguments = arguments
        .iter()
        .map(crate::script::ui::UiPayload::from_stored)
        .collect::<Result<Vec<_>, _>>()
        .map_err(UiVmError::Invalid)?;
    let (file_path, entry_fn) = if let Some((module, func)) = hiraku_ui::parse_component_ref(path) {
        (crate::script::navigation::module_name_to_path(module), Some(func.to_owned()))
    } else {
        let auto_fn = hiraku_script::parse_program(source)
            .ok()
            .and_then(|p| {
                let fns = hiraku_ui::exported_ui_functions(&p);
                (fns.len() == 1).then(|| fns.into_iter().next().unwrap())
            });
        (path.to_owned(), auto_fn)
    };
    let sources = ui_sources(&file_path, source);
    let manifest = ui_registry(&values).manifest();
    let document = cached_ui_document(&file_path, entry_fn.as_deref(), &sources, &manifest)?;
    evaluate_ui_document(&file_path, document, values, textures, terms, &arguments)
}

fn project_ui_document(
    vfs: &crate::vfs::HdpVfs,
    component_ref: &str,
    values: &UiContext,
) -> Result<(String, std::sync::Arc<hiraku_ui::UiDocument>), UiVmError> {
    if let Some(precompiled) =
        crate::script::project::precompiled_ui_document(vfs, component_ref, values)
            .map_err(UiVmError::Invalid)?
    {
        return Ok(precompiled);
    }
    let project = crate::script::project::ui_project_sources(vfs, component_ref)
        .map_err(UiVmError::Invalid)?;
    let manifest = project.registry(values).manifest();
    let doc = cached_ui_document(
        &project.entry_path,
        project.entry_function.as_deref(),
        &project.sources,
        &manifest,
    )?;
    Ok((project.entry_path.clone(), doc))
}

/// Check the same entrypoint as a live mount without evaluating the UI.
pub(in crate::script) fn validate_ui_project_entry(
    vfs: &crate::vfs::HdpVfs,
    component: &str,
    values: &UiContext,
) -> Result<(), UiVmError> {
    project_ui_document(vfs, component, values).map(|_| ())
}

pub(crate) fn evaluate_ui_project_with_args(
    vfs: &crate::vfs::HdpVfs,
    path: &str,
    mut values: UiContext,
    textures: &TextureCatalog,
    terms: &TermCatalog,
    arguments: &[crate::script::ui::UiPayload],
) -> Result<ScreenSpec, UiVmError> {
    if !values.custom_modules().has_ui_functions() && vfs.custom_modules().has_ui_functions() {
        values = values.with_custom_modules(vfs.custom_modules().clone());
    }
    let (entry_path, document) = project_ui_document(vfs, path, &values)?;
    evaluate_ui_document(&entry_path, document, values, textures, terms, arguments)
}

pub(crate) async fn prepare_ui_project_with_args(
    vfs: &crate::vfs::HdpVfs,
    path: &str,
    mut values: UiContext,
    textures: &TextureCatalog,
    terms: &TermCatalog,
    arguments: &[crate::script::ui::UiPayload],
) -> Result<ScreenSpec, UiVmError> {
    if !values.custom_modules().has_ui_functions() && vfs.custom_modules().has_ui_functions() {
        values = values.with_custom_modules(vfs.custom_modules().clone());
    }
    let (entry_path, document) = project_ui_document(vfs, path, &values)?;
    evaluate_ui_document(&entry_path, document, values, textures, terms, arguments)
}

#[cfg(test)]
pub(crate) fn evaluate_ui_sources_with_args(
    path: &str,
    sources: &[hiraku_script::ScriptSource],
    values: UiContext,
    textures: &TextureCatalog,
    terms: &TermCatalog,
    arguments: &[crate::script::ui::UiPayload],
    manifest: &hiraku_script::BuiltinManifest,
) -> Result<ScreenSpec, UiVmError> {
    let entry_fn = sources
        .iter()
        .find(|s| s.path == path)
        .and_then(|s| hiraku_script::parse_program(&s.source).ok())
        .and_then(|p| {
            let fns = hiraku_ui::exported_ui_functions(&p);
            (fns.len() == 1).then(|| fns.into_iter().next().unwrap())
        });
    let document = cached_ui_document(path, entry_fn.as_deref(), sources, manifest)?;
    evaluate_ui_document(path, document, values, textures, terms, arguments)
}

fn next_modal_instance_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

fn evaluate_ui_document(
    path: &str,
    document: std::sync::Arc<hiraku_ui::UiDocument>,
    values: UiContext,
    textures: &TextureCatalog,
    terms: &TermCatalog,
    arguments: &[crate::script::ui::UiPayload],
) -> Result<ScreenSpec, UiVmError> {
    let composition = UiComposition {
        role_codec: crate::script::capabilities::ui_roles::UiRoleCodec::from_manifest(
            &document.program.native_manifest,
        )
        .map_err(|error| UiVmError::Invalid(error.to_string()))?,
        document,
        values,
        path: path.to_owned(),
        arguments: arguments.to_vec(),
        globals: BTreeMap::new(),
        library_globals: BTreeMap::new(),
        initialized_modules: Default::default(),
        profile: Default::default(),
        modal_instance_id: next_modal_instance_id(),
    };
    composition.render(&BTreeMap::new(), textures, terms)
}

// Cache only immutable compiler output. Inputs, initializer state and writable
// globals below are allocated afresh for every mount.
static UI_DOCUMENTS: std::sync::LazyLock<
    std::sync::Mutex<
        std::collections::VecDeque<(blake3::Hash, std::sync::Arc<hiraku_ui::UiDocument>)>,
    >,
> = std::sync::LazyLock::new(Default::default);

fn ui_sources_fingerprint(
    path: &str,
    entry_function: Option<&str>,
    sources: &[hiraku_script::ScriptSource],
    manifest_hash: u64,
) -> blake3::Hash {
    let mut hash = blake3::Hasher::new();
    let mut field = |bytes: &[u8]| {
        hash.update(&(bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    };
    field(path.as_bytes());
    field(entry_function.unwrap_or_default().as_bytes());
    field(&manifest_hash.to_le_bytes());
    for source in sources {
        field(source.path.as_bytes());
        field(&[u8::from(source.namespace.is_some())]);
        field(source.namespace.as_deref().unwrap_or_default().as_bytes());
        field(source.source.as_bytes());
    }
    hash.finalize()
}

pub(crate) fn cached_ui_document(
    path: &str,
    entry_function: Option<&str>,
    sources: &[hiraku_script::ScriptSource],
    manifest: &hiraku_script::BuiltinManifest,
) -> Result<std::sync::Arc<hiraku_ui::UiDocument>, UiVmError> {
    let key = ui_sources_fingerprint(path, entry_function, sources, manifest.hash());
    {
        let mut cache = UI_DOCUMENTS
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(index) = cache.iter().position(|(candidate, _)| *candidate == key) {
            let entry = cache.remove(index).expect("located cached document");
            let document = entry.1.clone();
            cache.push_back(entry);
            return Ok(document);
        }
    }
    let policy = ui_project_policy(path, sources);
    let document = std::sync::Arc::new(
        hiraku_ui::UiDocument::compile_function_with_policy(
            path,
            entry_function,
            sources.to_vec(),
            manifest,
            RenderOptions::terminal(),
            &policy,
        )
        .map_err(|error| UiVmError::Invalid(error.to_string()))?,
    );
    const KEPT_UI_DOCUMENTS: usize = 12;
    let mut cache = UI_DOCUMENTS
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if let Some(index) = cache.iter().position(|(candidate, _)| *candidate == key) {
        let entry = cache.remove(index).expect("located cached document");
        let existing = entry.1.clone();
        cache.push_back(entry);
        return Ok(existing);
    }
    if cache.len() >= KEPT_UI_DOCUMENTS {
        cache.pop_front();
    }
    cache.push_back((key, document.clone()));
    Ok(document)
}

/// For one key, a missing record must satisfy *every* fallback used by this
/// render; a present record must match every value returned. This also handles
/// two reads of a missing key with different defaults.
#[derive(Debug)]
struct ProfileExpectation {
    present: Option<Value>,
    missing: bool,
}

fn profile_scalar(value: &Value) -> bool {
    matches!(value, Value::Bool(_) | Value::Int(_) | Value::UInt(_) | Value::String(_)
        | Value::Duration(_) | Value::Number(_))
}

fn same_profile_scalar(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => a.to_bits() == b.to_bits(),
        _ => profile_scalar(left) && left == right,
    }
}

#[derive(Debug, Default)]
pub(super) struct ProfileReads(BTreeMap<String, ProfileExpectation>);

impl ProfileReads {
    pub(super) fn record(&mut self, key: String, value: Option<&Value>) {
        use std::collections::btree_map::Entry;
        match self.0.entry(key) {
            Entry::Vacant(entry) => {
                entry.insert(ProfileExpectation {
                    present: value.filter(|v| profile_scalar(v)).cloned(),
                    missing: value.is_none(),
                });
            }
            Entry::Occupied(mut entry) => {
                let expected = entry.get_mut();
                expected.missing &= value.is_none();
                match (expected.present.as_ref(), value) {
                    (Some(prev), Some(curr)) if same_profile_scalar(prev, curr) => {}
                    _ => expected.present = None,
                }
            }
        }
    }
}

#[derive(Debug, Default, Clone)]
pub(super) enum ProfileSubscription {
    /// No successful tree for these inputs. A failed new branch might have
    /// read a different key from the last tree; retry on the next revision.
    #[default]
    Unrendered,
    Empty,
    Observed(std::sync::Arc<ProfileSnapshot>),
}

#[derive(Debug)]
pub(super) struct ProfileSnapshot {
    reads: ProfileReads,
    /// Packed `((revision & (u64::MAX >> 1)) << 1) | u64::from(changed)`, or `u64::MAX` for `None`.
    checked: std::sync::atomic::AtomicU64,
}

impl From<ProfileReads> for ProfileSubscription {
    fn from(reads: ProfileReads) -> Self {
        if reads.0.is_empty() {
            Self::Empty
        } else {
            Self::Observed(std::sync::Arc::new(ProfileSnapshot {
                reads,
                checked: std::sync::atomic::AtomicU64::new(ProfileSnapshot::UNCHECKED),
            }))
        }
    }
}

impl ProfileSnapshot {
    const UNCHECKED: u64 = u64::MAX;
    const REVISION_MASK: u64 = u64::MAX >> 1;

    pub(super) fn changed(&self, revision: u64, mut cached: impl FnMut(&str) -> Result<Option<Value>, NativeError>) -> bool {
        let rev_key = revision & Self::REVISION_MASK;
        let packed = self.checked.load(std::sync::atomic::Ordering::Acquire);
        if packed != Self::UNCHECKED && (packed >> 1) == rev_key {
            return (packed & 1) != 0;
        }
        let changed = self.reads.0.iter().any(|(key, expected)| {
            if expected.present.is_none() && !expected.missing { return true; }
            match cached(key) {
                Ok(None) => !expected.missing,
                Ok(Some(value)) => !expected.present.as_ref().is_some_and(|v| same_profile_scalar(v, &value)),
                // Cold cache, decoding error or contention: let the normal IO
                // worker decide. Never fetch or warm storage on the frame thread.
                Err(_) => true,
            }
        });
        self.checked.store(
            (rev_key << 1) | u64::from(changed),
            std::sync::atomic::Ordering::Release,
        );
        changed
    }
}

/// Compiled UI code plus per-mount inputs. Recomposition never recompiles source
/// or imports local state into the story namespace.
#[derive(Clone, Debug)]
pub(crate) struct UiComposition {
    pub(crate) document: std::sync::Arc<hiraku_ui::UiDocument>,
    pub(crate) role_codec: crate::script::capabilities::ui_roles::UiRoleCodec,
    pub(crate) values: UiContext,
    pub(crate) path: String,
    pub(crate) arguments: Vec<crate::script::ui::UiPayload>,
    pub(crate) globals: BTreeMap<String, Value>,
    pub(crate) library_globals: BTreeMap<String, Value>,
    pub(crate) initialized_modules: std::collections::BTreeSet<String>,
    pub(super) profile: ProfileSubscription,
    pub(crate) modal_instance_id: u64,
}

impl UiComposition {
    /// Canonical `"module.path::fn_name"` identity of the mounted UI entry function, if known.
    pub(crate) fn component_ref(&self) -> Option<String> {
        let module = self.document.program.modules.get(self.document.entry.0 as usize)?;
        let module_name = module.name.as_deref()?;
        let entry_sym = self.document.entry_symbol?;
        let full_symbol = module
            .bytecode
            .symbols
            .resolve(entry_sym)
            .or_else(|| module.execution_bytecode().symbols.resolve(entry_sym))?;
        let fn_name = full_symbol
            .strip_prefix(module_name)
            .and_then(|rest| rest.strip_prefix('.'))
            .unwrap_or(full_symbol);
        Some(hiraku_ui::format_component_ref(module_name, fn_name))
    }

    /// Matches either a canonical component ref (`.allowOverlay(@mod.fn)`) or
    /// a legacy file path string (`.allowOverlay("ui/foo.hks")`), including
    /// when `self.path` is mounted from an `hdp://<archive>/...` URI.
    pub(crate) fn matches_allowed_overlay(&self, allowed: &str) -> bool {
        if self.path == allowed || self.component_ref().as_deref() == Some(allowed) {
            return true;
        }
        self.path
            .strip_prefix("hdp://")
            .and_then(|rest| rest.split_once('/'))
            .is_some_and(|(_, relative)| relative == allowed)
    }

    fn is_io_native_call(name: &str) -> bool {
        name.starts_with("profile.")
            || matches!(
                name,
                "storage.exists" | "storage.thumbnail" | "storage.problem" | "storage.details"
            )
    }

    pub(crate) fn requires_io(&self) -> bool {
        self.document
            .plan
            .composition_native_calls
            .iter()
            .any(|name| Self::is_io_native_call(name))
    }

    /// True when composition-time I/O consists solely of read-only queries backed
    /// by in-memory caches (`profile.read_raw`, `storage.exists`, `storage.thumbnail`,
    /// `storage.problem`, `storage.details`), which can be satisfied synchronously
    /// without waiting for background write durability or spawning an async worker.
    pub(crate) fn can_try_sync_cached_recompose(&self) -> bool {
        let mut saw_cached_read = false;
        for name in &self.document.plan.composition_native_calls {
            if !Self::is_io_native_call(name) {
                continue;
            }
            if matches!(
                name.as_str(),
                "profile.read_raw"
                    | "storage.exists"
                    | "storage.thumbnail"
                    | "storage.problem"
                    | "storage.details"
            ) {
                saw_cached_read = true;
            } else {
                return false;
            }
        }
        saw_cached_read
    }

    pub(crate) fn observes_history(&self) -> bool {
        self.document.plan.read_globals.contains("history")
            || self
                .document
                .plan
                .structural_paths
                .iter()
                .any(|path| path == "history" || path.starts_with("history."))
            || !self.document.global_field_access("history").is_empty()
    }

    /// True when this screen reads heavy `history` data (`entries`, `text`,
    /// `scenes`, whole `history`, or any field outside the lightweight seek/title set).
    pub(crate) fn observes_heavy_history(&self) -> bool {
        const LIGHTWEIGHT_HISTORY_FIELDS: &[&str] = &[
            "canPreviousScene",
            "canPreviousChoice",
            "canNextScene",
            "canNextChoice",
            "currentSceneTitles",
        ];
        if self.document.plan.structural_paths.iter().any(|path| {
            path == "history"
                || path.strip_prefix("history.").is_some_and(|rest| {
                    let field = rest.split('.').next().unwrap_or(rest);
                    !LIGHTWEIGHT_HISTORY_FIELDS.contains(&field)
                })
        }) {
            return true;
        }
        let access = self.document.global_field_access("history");
        access.whole
            || access
                .fields
                .iter()
                .any(|field| !LIGHTWEIGHT_HISTORY_FIELDS.contains(&field.as_str()))
    }

    pub(crate) fn observes_service(&self, service: &str) -> bool {
        if service == "localization" {
            // Any text literal may have a translation id; language switches are rare.
            return true;
        }
        if service == "profile" {
            // A live property may first take its profile-reading branch after
            // mount. Keep publishing revisions for it without rebuilding the tree.
            return matches!(self.profile, ProfileSubscription::Observed(_))
                || self.document.plan.composition_native_calls.contains("profile.read_raw");
        }
        self.document.plan.native_calls.iter().any(|name| {
            let capability = self
                .document
                .program
                .native_manifest
                .required_capability(hiraku_script::native::stable_builtin_id(name));
            ui_native_service(name, capability) == Some(service)
        })
    }

    pub(crate) fn pending_profile_revision(&self, models: &crate::ui::UiModels) -> Option<u64> {
        let revision = models.service_revisions.get("profile").copied().unwrap_or_default();
        (self.values.service_revision("profile") != revision && self.observes_service("profile")).then_some(revision)
    }

    pub(crate) fn failed_render(mut self: std::sync::Arc<Self>) -> std::sync::Arc<Self> {
        std::sync::Arc::make_mut(&mut self).profile = ProfileSubscription::Unrendered;
        self
    }

    pub(crate) fn models_changed(&self, models: &crate::ui::UiModels) -> bool {
        if !matches!(self.profile, ProfileSubscription::Empty)
            && let Some(revision) = self.pending_profile_revision(models)
        {
            let changed = match &self.profile {
                ProfileSubscription::Empty => false,
                ProfileSubscription::Unrendered => true,
                ProfileSubscription::Observed(snapshot) => {
                    let symbols = &self.document.program.modules[self.document.entry.0 as usize].execution_bytecode().symbols;
                    snapshot.changed(revision, |key| {
                        use crate::storage::ui_queries::{profile_record, ReadMode};
                        profile_record(key, ReadMode::Cached)?
                            .map(|record| hiraku_script::persistence::from_value(record, symbols))
                            .transpose().map_err(NativeError::message)
                    })
                }
            };
            if changed { return true; }
        }
        let services_changed = self.document.plan.native_calls.iter().any(|name| {
            if name.starts_with("profile.") { return false; }
            let capability = self
                .document
                .program
                .native_manifest
                .required_capability(hiraku_script::native::stable_builtin_id(name));
            ui_native_service(name, capability).is_some_and(|service| {
                self.values.service_revision(service)
                    != models
                        .service_revisions
                        .get(service)
                        .copied()
                        .unwrap_or_default()
            })
        });
        services_changed
            || (self.document.plan.native_calls.contains("choiceOptions")
                && models.get("choice").is_some()
                && models.get("choice") != self.values.story_value("choice"))
            || self.document.plan.structural_paths.iter().any(|path| {
                // Invocation inputs can exist only in UiContext, not UiModels.
                !self.document.owned_globals.iter().any(|root| {
                    path == root
                        || path
                            .strip_prefix(root.as_str())
                            .is_some_and(|rest| rest.starts_with('.'))
                }) && models.get(path).is_some()
                    && models.get(path) != self.values.story_value(path)
            })
    }

    pub(crate) fn with_models(&self, models: &crate::ui::UiModels) -> Self {
        let mut next = self.clone();
        next.values.update_models(models);
        next
    }

    pub(crate) fn render(
        &self,
        globals: &BTreeMap<String, Value>,
        textures: &TextureCatalog,
        terms: &TermCatalog,
    ) -> Result<ScreenSpec, UiVmError> {
        self.render_with_read_mode(
            globals,
            textures,
            terms,
            crate::storage::ui_queries::ReadMode::Blocking,
        )
    }

    /// Attempts a zero-I/O synchronous render using `ReadMode::Cached`.
    /// Returns `Err(UiVmError::Preparing)` if any cached query misses (`WouldBlock`).
    pub(crate) fn render_cached(
        &self,
        globals: &BTreeMap<String, Value>,
        textures: &TextureCatalog,
        terms: &TermCatalog,
    ) -> Result<ScreenSpec, UiVmError> {
        self.render_with_read_mode(
            globals,
            textures,
            terms,
            crate::storage::ui_queries::ReadMode::Cached,
        )
    }

    fn render_with_read_mode(
        &self,
        globals: &BTreeMap<String, Value>,
        textures: &TextureCatalog,
        terms: &TermCatalog,
        read_mode: crate::storage::ui_queries::ReadMode,
    ) -> Result<ScreenSpec, UiVmError> {
        let symbols = &self.document.program.modules[self.document.entry.0 as usize]
            .execution_bytecode()
            .symbols;
        let decoded_arguments = self
            .arguments
            .iter()
            .map(|payload| payload.decode(symbols, &self.document.program))
            .collect::<Result<Vec<_>, _>>()
            .map_err(UiVmError::Invalid)?;
        let bytecode_symbols = &self.document.program.modules[self.document.entry.0 as usize]
            .bytecode
            .symbols;
        let modal_info = modal_entry_info(self.document.entry_signature(), bytecode_symbols);
        let invocation_args = if modal_info.is_some() {
            let props = decoded_arguments.into_iter().next().unwrap_or(Value::Unit);
            vec![build_modal_context_value(&self.document, symbols, props)?]
        } else {
            match self.document.entry_mode {
                hiraku_ui::UiEntryMode::TopLevel | hiraku_ui::UiEntryMode::NoArgs => Vec::new(),
                hiraku_ui::UiEntryMode::PropsOnly => {
                    if decoded_arguments.is_empty()
                        && self.document.entry_signature().is_some_and(|sig| {
                            matches!(sig.parameters.as_slice(), [ScriptType::Unit])
                        })
                    {
                        vec![Value::Unit]
                    } else {
                        decoded_arguments
                    }
                }
                hiraku_ui::UiEntryMode::Modal {
                    close_takes_value, ..
                } => vec![modal_close_callable(&self.document, close_takes_value)?],
                hiraku_ui::UiEntryMode::ModalWithProps {
                    close_takes_value, ..
                } => {
                    let mut args = decoded_arguments;
                    args.push(modal_close_callable(&self.document, close_takes_value)?);
                    args
                }
            }
        };
        let vm = self
            .document
            .invocation(invocation_args)
            .map_err(|error| UiVmError::Runtime(error.to_string()))?;
        static RENDER_REGISTRY: std::sync::LazyLock<NativeRegistry<UiVmContext>> =
            std::sync::LazyLock::new(|| ui_registry(&UiContext::default()));
        let custom_registry = self.values.custom_modules().ui_registry();
        let registry: &NativeRegistry<UiVmContext> = custom_registry
            .as_deref()
            .unwrap_or(&*RENDER_REGISTRY);
        let materialize_program = self.document.program.clone();
        let mut context =
            UiVmContext::new(self.values.clone(), terms.clone()).with_navigation_origin(&self.path);
        context.read_mode = read_mode;
        context.profile_reads = Some(Default::default());
        context.manifest = Some(self.document.program.native_manifest.clone());
        context.program = Some(self.document.program.clone());
        context.document = Some(self.document.clone());
        context.in_callback = false;
        context.modal_instance_id = Some(self.modal_instance_id);
        context.role_codec = Some(self.role_codec);
        context.owned_globals = self.document.owned_globals.clone();
        context.local_globals = self.globals.clone();
        context.library_names = self.document.library_globals.clone();
        context.library_globals = self.library_globals.clone();
        context.initialized_modules = self.initialized_modules.clone();
        if self.document.entry_mode == hiraku_ui::UiEntryMode::TopLevel
            && let Some(name) = self.document.program.modules[self.document.entry.0 as usize]
                .name
                .as_deref()
        {
            context.initialized_modules.remove(name);
        }
        context.library_globals.extend(
            globals
                .iter()
                .filter(|(name, _)| context.library_names.contains(*name))
                .map(|(name, value)| (name.clone(), value.clone())),
        );
        context.local_globals.extend(
            globals
                .iter()
                .filter(|(name, _)| {
                    self.document.owned_globals.contains(*name) || name.starts_with("__ui_state.")
                })
                .map(|(name, value)| (name.clone(), value.clone())),
        );
        let entry_module = &self.document.program.modules[self.document.entry.0 as usize];
        let needs_initializer = self.document.entry_symbol.is_some()
            && (entry_module.name.is_none()
                || entry_module.initialization_order().iter().any(|dep_id| {
                    self.document
                        .program
                        .modules
                        .get(dep_id.0 as usize)
                        .and_then(|module| module.name.as_deref())
                        .is_none_or(|name| !context.initialized_modules.contains(name))
                }));
        if needs_initializer
            && let Some(initializer) = self
                .document
                .initializer()
                .map_err(|error| UiVmError::Runtime(error.to_string()))?
        {
            if !collect_nodes(initializer, registry, &mut context)?.is_empty() {
                return Err(UiVmError::Invalid(
                    "a UI document must emit nodes inside its entrypoint function, not at module scope"
                        .into(),
                ));
            }
        }
        let mut render_vm = UiRenderVm::new(vm);
        let roots = if self.document.entry_mode != hiraku_ui::UiEntryMode::TopLevel
            && let Some(entry_callable) = self.document.entry_callable()
        {
            collect_nodes_for_callable_reusing(
                &mut render_vm,
                &entry_callable,
                &materialize_program,
                registry,
                &mut context,
            )?
        } else {
            collect_nodes_reusing(&mut render_vm, registry, &mut context)?
        };
        context.render_vm = Some(render_vm);
        if roots.len() != 1 {
            return Err(UiVmError::Invalid(format!(
                "a UI document must produce exactly one root node, got {}",
                roots.len()
            )));
        }
        let mut screen = materialize_screen(
            roots[0],
            &materialize_program,
            registry,
            &mut context,
            textures,
        )?;
        if screen.on_back.is_none() {
            let default_back = if let Some((result_is_unit, result_is_optional)) = modal_info {
                if result_is_unit {
                    Some("__uiModalCloseUnit")
                } else if screen.dismissible && result_is_optional {
                    Some("__uiModalCloseNull")
                } else {
                    None
                }
            } else {
                match self.document.entry_mode {
                    hiraku_ui::UiEntryMode::Modal {
                        result_is_unit,
                        result_is_optional,
                        ..
                    }
                    | hiraku_ui::UiEntryMode::ModalWithProps {
                        result_is_unit,
                        result_is_optional,
                        ..
                    } => {
                        if result_is_unit {
                            Some("__uiModalCloseUnit")
                        } else if screen.dismissible && result_is_optional {
                            Some("__uiModalCloseNull")
                        } else {
                            None
                        }
                    }
                    _ => None,
                }
            };
            if let Some(helper) = default_back {
                let value = modal_helper_callable(&self.document, helper)?;
                let callable = HksCallable::from_hks_value(&value)
                    .map_err(|error| UiVmError::Invalid(error.to_string()))?;
                screen.on_back = Some(crate::script::ui_vm::materialization::ui_callback(
                    callable,
                    &materialize_program,
                    &context,
                ));
            }
        }
        let mut next = self.clone();
        next.globals = context.local_globals;
        next.library_globals = context.library_globals;
        next.initialized_modules = context.initialized_modules;
        next.profile = context.profile_reads.expect("composition records profile reads").into();
        screen.modal_instance_id = Some(self.modal_instance_id);
        screen.composition = Some(std::sync::Arc::new(next));
        Ok(screen)
    }
}

pub(crate) fn ui_stdlib_source() -> hiraku_script::ScriptSource {
    hiraku_script::ScriptSource {
        path: UI_STDLIB_PATH.into(),
        namespace: None,
        source: UI_STDLIB_SOURCE.into(),
    }
}

fn modal_entry_info(
    signature: Option<&hiraku_script::FunctionSignature>,
    symbols: &hiraku_script::SymbolManifest,
) -> Option<(bool, bool)> {
    let sig = signature?;
    let [ScriptType::Struct { name, arguments, .. }] = sig.parameters.as_slice() else {
        return None;
    };
    if symbols.resolve(*name) != Some("Modal") || arguments.len() != 2 {
        return None;
    }
    let result_is_unit = matches!(arguments[1], ScriptType::Unit);
    let result_is_optional = matches!(arguments[1], ScriptType::Optional(_));
    Some((result_is_unit, result_is_optional))
}

fn build_modal_context_value(
    document: &hiraku_ui::UiDocument,
    symbols: &hiraku_script::SymbolManifest,
    props: Value,
) -> Result<Value, UiVmError> {
    let close_fn = modal_helper_callable(document, "__uiModalClose")?;
    let closer_sym = symbols
        .find("Closer")
        .or_else(|| document.program.native_manifest.symbols().find("Closer"))
        .ok_or_else(|| UiVmError::Invalid("missing `Closer` symbol in UI program".into()))?;
    let modal_sym = symbols
        .find("Modal")
        .or_else(|| document.program.native_manifest.symbols().find("Modal"))
        .ok_or_else(|| UiVmError::Invalid("missing `Modal` symbol in UI program".into()))?;
    let closer = Value::Typed {
        type_id: closer_sym,
        value: Box::new(Value::Map(hiraku_script::IndexMap::from([(
            "close".to_string(),
            close_fn.clone(),
        )]))),
    };
    Ok(Value::Typed {
        type_id: modal_sym,
        value: Box::new(Value::Map(hiraku_script::IndexMap::from([
            ("props".to_string(), props),
            ("closer".to_string(), closer),
            ("close".to_string(), close_fn),
        ]))),
    })
}

fn modal_close_callable(
    document: &hiraku_ui::UiDocument,
    takes_value: bool,
) -> Result<Value, UiVmError> {
    let fn_name = if takes_value {
        "__uiModalClose"
    } else {
        "__uiModalCloseUnit"
    };
    modal_helper_callable(document, fn_name)
}

fn modal_helper_callable(
    document: &hiraku_ui::UiDocument,
    fn_name: &str,
) -> Result<Value, UiVmError> {
    for (mod_idx, module) in document.program.modules.iter().enumerate() {
        if let Some(symbol) = module.execution_bytecode().symbols.find(fn_name)
            && module.execution_bytecode().function_index(symbol).is_some()
        {
            return Ok(Value::Function {
                module: Some(mod_idx as u32),
                symbol,
            });
        }
    }
    Err(UiVmError::Invalid(format!(
        "embedded modal close helper `{fn_name}` is missing from compiled UI program"
    )))
}

pub(crate) fn authoring_api() -> (hiraku_script::BuiltinManifest, hiraku_script::ScriptSource) {
    authoring_api_with_modules(&crate::script::custom_modules::CustomNativeModules::default())
}

pub(crate) fn authoring_api_with_modules(
    modules: &crate::script::custom_modules::CustomNativeModules,
) -> (hiraku_script::BuiltinManifest, hiraku_script::ScriptSource) {
    let manifest = if modules.has_ui_functions() {
        modules.ui_manifest()
    } else {
        ui_registry(&UiContext::default()).manifest()
    };
    (manifest, ui_stdlib_source())
}

pub(crate) fn ui_project_policy(
    entry: &str,
    sources: &[hiraku_script::ScriptSource],
) -> hiraku_script::ProjectLinkPolicy {
    let mut policy = hiraku_script::ProjectLinkPolicy::default();
    for source in sources {
        policy.grant(&source.path, "storage.read");
        if source.path == entry
            || source.path.starts_with("embedded://")
            || crate::script::ui_contracts::is_ui_module_source(&source.source)
        {
            for capability in crate::authoring::ScriptDomain::Ui.capabilities() {
                policy.grant(&source.path, *capability);
            }
        }
    }
    policy
}

pub(crate) fn ui_sources(path: &str, source: &str) -> Vec<hiraku_script::ScriptSource> {
    vec![
        crate::script::stdlib::ui_types_source(crate::authoring::ScriptDomain::Ui),
        ui_stdlib_source(),
        crate::script::stdlib::profile_source(crate::authoring::ScriptDomain::Ui),
        hiraku_script::ScriptSource {
            path: path.into(),
            namespace: None,
            source: source.into(),
        },
    ]
}

pub(crate) struct UiProjectSources {
    pub(in crate::script) entry_path: String,
    pub(in crate::script) entry_function: Option<String>,
    pub(in crate::script) sources: Vec<hiraku_script::ScriptSource>,
    pub(in crate::script) namespaces: std::collections::BTreeSet<std::sync::Arc<str>>,
}

impl UiProjectSources {
    pub(super) fn registry(&self, values: &UiContext) -> NativeRegistry<UiVmContext> {
        super::registration::registry_with_models(values, |name| {
            name.rsplit_once('.')
                .is_none_or(|(owner, _)| !self.namespaces.contains(owner))
        })
    }
}

pub(crate) fn project_error_text(errors: Vec<hiraku_script::ProjectError>) -> String {
    errors
        .into_iter()
        .map(|error| format!("{}: {}", error.path, error.error.message))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
pub(crate) fn ui_project_sources(
    path: &str,
    source: &str,
    mut sources: Vec<hiraku_script::ScriptSource>,
) -> Result<std::sync::Arc<UiProjectSources>, String> {
    sources.retain(|candidate| candidate.path != path);
    sources.push(hiraku_script::ScriptSource {
        path: path.into(),
        namespace: None,
        source: source.into(),
    });
    let selected = crate::script::project::index::StoryIndex::new(&sources)
        .and_then(|idx| idx.ui_sources_for(&sources, path));
    let mut ui_sources = vec![
        crate::script::stdlib::ui_types_source(crate::authoring::ScriptDomain::Ui),
        ui_stdlib_source(),
        crate::script::stdlib::profile_source(crate::authoring::ScriptDomain::Ui),
    ];
    let mut namespaces = std::collections::BTreeSet::new();
    match selected {
        Ok(selected) => {
            for (id, stub_only) in selected {
                let src = &sources[id];
                if let Ok(mod_name) = hiraku_script::project::canonical_module_name(&src.path) {
                    namespaces.insert(std::sync::Arc::<str>::from(mod_name));
                }
                if stub_only {
                    if crate::script::ui_contracts::is_ui_module_source(&src.source) {
                        ui_sources.push(crate::script::ui_contracts::story_stub_for_ui_module(src));
                    } else {
                        ui_sources.push(crate::script::ui_contracts::ui_stub_for_story_module(src));
                    }
                } else if src.path == path
                    || crate::script::ui_contracts::is_ui_module_source(&src.source)
                    || crate::script::ui_contracts::is_ui_compatible_declaration_module(&src.source)
                {
                    ui_sources.push(src.clone());
                } else {
                    ui_sources.push(crate::script::ui_contracts::ui_stub_for_story_module(src));
                }
            }
        }
        Err(_) => {
            for src in &sources {
                if let Ok(mod_name) = hiraku_script::project::canonical_module_name(&src.path) {
                    namespaces.insert(std::sync::Arc::<str>::from(mod_name));
                }
                if src.path == path
                    || crate::script::ui_contracts::is_ui_module_source(&src.source)
                    || crate::script::ui_contracts::is_ui_compatible_declaration_module(&src.source)
                {
                    ui_sources.push(src.clone());
                } else {
                    ui_sources.push(crate::script::ui_contracts::ui_stub_for_story_module(src));
                }
            }
        }
    }
    let entry_function = hiraku_script::parse_program(source)
        .ok()
        .and_then(|p| {
            let fns = hiraku_ui::exported_ui_functions(&p);
            (fns.len() == 1).then(|| fns.into_iter().next().unwrap())
        });
    Ok(std::sync::Arc::new(UiProjectSources {
        entry_path: path.to_owned(),
        entry_function,
        sources: ui_sources,
        namespaces,
    }))
}

#[derive(Default)]
pub(crate) struct StoryModelTypes(pub(crate) BTreeMap<String, ScriptType>);

pub(crate) fn base_ui_manifest_hash_with_modules(
    modules: &crate::script::custom_modules::CustomNativeModules,
) -> u64 {
    if modules.has_ui_functions() {
        modules.ui_manifest().hash()
    } else {
        super::registration::ui_registry(&UiContext::default())
            .manifest()
            .hash()
    }
}

pub(crate) fn ui_manifest_for_bundle(
    values: &UiContext,
    namespaces: &std::collections::BTreeSet<std::sync::Arc<str>>,
) -> hiraku_script::BuiltinManifest {
    super::registration::registry_with_models(values, |name| {
        name.rsplit_once('.')
            .is_none_or(|(owner, _)| !namespaces.contains(owner))
    })
    .manifest()
}

pub(crate) fn compile_project_ui_documents_with_modules(
    sources: &[hiraku_script::ScriptSource],
    story_models: StoryModelTypes,
    modules: &crate::script::custom_modules::CustomNativeModules,
) -> Result<crate::script::bytecode_bundle::CompiledUiBundle, String> {
    let values = UiContext::default().with_custom_modules(modules.clone());
    let mut ui_entries: Vec<(String, Option<String>, Option<String>)> = Vec::new();
    let mut compiled_sources = vec![
        crate::script::stdlib::ui_types_source(crate::authoring::ScriptDomain::Ui),
        ui_stdlib_source(),
        crate::script::stdlib::profile_source(crate::authoring::ScriptDomain::Ui),
    ];
    let mut namespaces = std::collections::BTreeSet::new();
    let mut ui_module_paths = std::collections::BTreeSet::new();
    for src in sources {
        let mod_name = hiraku_script::project::canonical_module_name(&src.path).ok();
        if let Some(mod_name) = &mod_name {
            namespaces.insert(std::sync::Arc::<str>::from(mod_name.as_str()));
        }
        if let Ok(parsed) = hiraku_script::parse_program(&src.source) {
            let ui_fns = hiraku_ui::exported_ui_functions(&parsed);
            if !ui_fns.is_empty() {
                ui_module_paths.insert(src.path.clone());
                compiled_sources.push(src.clone());
                let single_default = ui_fns.len() == 1;
                for func in ui_fns {
                    let ref_key = mod_name
                        .as_deref()
                        .map(|m| hiraku_ui::format_component_ref(m, &func));
                    ui_entries.push((src.path.clone(), Some(func.clone()), ref_key));
                    if single_default {
                        ui_entries.push((src.path.clone(), Some(func), Some(src.path.clone())));
                    }
                }
                continue;
            }
        }
        if crate::script::ui_contracts::is_ui_module_source(&src.source) {
            ui_module_paths.insert(src.path.clone());
            compiled_sources.push(src.clone());
            ui_entries.push((src.path.clone(), None, Some(src.path.clone())));
        } else if crate::script::ui_contracts::is_ui_compatible_declaration_module(&src.source) {
            compiled_sources.push(src.clone());
        } else {
            compiled_sources.push(crate::script::ui_contracts::ui_stub_for_story_module(src));
        }
    }

    let base_manifest = super::registration::registry_with_models(&values, |name| {
        name.rsplit_once('.')
            .is_none_or(|(owner, _)| !namespaces.contains(owner))
    })
    .manifest();
    let mut globals: BTreeMap<String, ScriptType> = story_models
        .0
        .into_iter()
        .filter(|(name, _)| {
            name.rsplit_once('.')
                .is_none_or(|(owner, _)| !namespaces.contains(owner))
        })
        .collect();
    globals.extend(base_manifest.globals().clone());
    let manifest = base_manifest.with_globals(globals);

    let index = crate::script::project::index::StoryIndex::new(sources)?;
    let prepared_by_path: BTreeMap<String, hiraku_script::ScriptSource> = compiled_sources
        .iter()
        .filter(|src| !src.path.starts_with("embedded://"))
        .map(|src| (src.path.clone(), src.clone()))
        .collect();
    let ui_stubs: BTreeMap<String, hiraku_script::ScriptSource> = compiled_sources
        .iter()
        .filter(|src| ui_module_paths.contains(&src.path))
        .map(|src| {
            (
                src.path.clone(),
                crate::script::ui_contracts::story_stub_for_ui_module(src),
            )
        })
        .collect();

    let mut documents = Vec::new();
    let mut keys = BTreeMap::new();
    let mut compiled_cache: BTreeMap<(String, Option<String>), usize> = BTreeMap::new();
    for (entry_path, entry_fn, key) in ui_entries {
        let Some(key) = key else {
            continue;
        };
        let cache_key = (entry_path.clone(), entry_fn.clone());
        if let Some(&idx) = compiled_cache.get(&cache_key) {
            keys.insert(key, idx);
            continue;
        }
        let selected = index.ui_sources_for(sources, &entry_path)?;
        let mut entry_sources = vec![
            crate::script::stdlib::ui_types_source(crate::authoring::ScriptDomain::Ui),
            ui_stdlib_source(),
            crate::script::stdlib::profile_source(crate::authoring::ScriptDomain::Ui),
        ];
        let mut entry_namespaces = Vec::new();
        for (id, stub_only) in selected {
            let src = &sources[id];
            if let Ok(mod_name) = hiraku_script::project::canonical_module_name(&src.path) {
                entry_namespaces.push(mod_name);
            }
            if stub_only {
                if let Some(stub) = ui_stubs.get(&src.path) {
                    entry_sources.push(stub.clone());
                } else {
                    entry_sources.push(crate::script::ui_contracts::ui_stub_for_story_module(src));
                }
            } else if src.path == entry_path {
                entry_sources.push(src.clone());
            } else if let Some(prepared) = prepared_by_path.get(&src.path) {
                entry_sources.push(prepared.clone());
            }
        }
        let policy = ui_project_policy(&entry_path, &entry_sources);
        let document = hiraku_ui::UiDocument::compile_function_with_policy(
            &entry_path,
            entry_fn.as_deref(),
            entry_sources,
            &manifest,
            RenderOptions::plain(),
            &policy,
        )
        .map_err(|err| format!("failed to compile UI `{key}`: {err}"))?;
        let bundle_entry = crate::script::bytecode_bundle::SerializedUiBundleEntry {
            entry_path: entry_path.clone(),
            namespaces: entry_namespaces,
            document: document.to_serializable(true),
        };
        let idx = documents.len();
        documents.push(bundle_entry);
        compiled_cache.insert(cache_key, idx);
        keys.insert(key, idx);
    }
    Ok(crate::script::bytecode_bundle::CompiledUiBundle { documents, keys })
}

impl hiraku_script::hir::HirPass for StoryModelTypes {
    fn run<'hir>(
        &mut self,
        _: &'hir hiraku_script::HirArena,
        program: &mut hiraku_script::HirProgram<'hir>,
        _: &hiraku_script::BuiltinManifest,
    ) -> Result<(), Vec<hiraku_script::CompileError>> {
        fn portable(ty: &ScriptType) -> bool {
            match ty {
                ScriptType::Bool
                | ScriptType::Int
                | ScriptType::UInt
                | ScriptType::Float
                | ScriptType::Duration
                | ScriptType::String => true,
                ScriptType::List(inner) => portable(inner),
                ScriptType::Record(fields) | ScriptType::PartialRecord(fields) => {
                    fields.values().all(portable)
                }
                ScriptType::Map(key, value) => **key == ScriptType::String && portable(value),
                _ => false,
            }
        }
        for global in program.globals {
            if let Some(ty) = program.types.get(global.ty).filter(|ty| portable(ty)) {
                if let Some(name) = program.symbols.resolve(global.name) {
                    self.0.insert(name.to_owned(), ty.clone());
                }
            }
        }
        Ok(())
    }
}

pub(crate) fn check_ui_project_sources(
    sources: Vec<hiraku_script::ScriptSource>,
) -> Vec<hiraku_script::Diagnostic> {
    check_ui_project_sources_with_modules(
        sources,
        &crate::script::custom_modules::CustomNativeModules::default(),
    )
}

pub(crate) fn check_ui_project_sources_with_modules(
    sources: Vec<hiraku_script::ScriptSource>,
    modules: &crate::script::custom_modules::CustomNativeModules,
) -> Vec<hiraku_script::Diagnostic> {
    let mut diagnostics = Vec::new();
    let mut story_models = StoryModelTypes::default();
    let _ = crate::script::project::compile_library_project_with_pass_and_modules(
        sources.clone(),
        Some(&mut story_models),
        modules,
    );
    let values = UiContext::default().with_custom_modules(modules.clone());
    let mut ui_entries = Vec::new();
    let mut compiled_sources = vec![
        crate::script::stdlib::ui_types_source(crate::authoring::ScriptDomain::Ui),
        ui_stdlib_source(),
        crate::script::stdlib::profile_source(crate::authoring::ScriptDomain::Ui),
    ];
    let mut namespaces = std::collections::BTreeSet::new();
    let mut ui_module_paths = std::collections::BTreeSet::new();
    for src in &sources {
        if let Ok(mod_name) = hiraku_script::project::canonical_module_name(&src.path) {
            namespaces.insert(std::sync::Arc::<str>::from(mod_name));
        }
        if let Ok(parsed) = hiraku_script::parse_program(&src.source) {
            let ui_fns = hiraku_ui::exported_ui_functions(&parsed);
            if !ui_fns.is_empty() {
                ui_module_paths.insert(src.path.clone());
                compiled_sources.push(src.clone());
                for func in ui_fns {
                    ui_entries.push((src.path.clone(), func));
                }
                continue;
            }
        }
        if crate::script::ui_contracts::is_ui_compatible_declaration_module(&src.source) {
            compiled_sources.push(src.clone());
        } else {
            compiled_sources.push(crate::script::ui_contracts::ui_stub_for_story_module(src));
        }
    }
    let manifest = {
        let base = super::registration::registry_with_models(&values, |name| {
            name.rsplit_once('.')
                .is_none_or(|(owner, _)| !namespaces.contains(owner))
        })
        .manifest();
        let mut globals: BTreeMap<String, ScriptType> = story_models
            .0
            .into_iter()
            .filter(|(name, _)| {
                name.rsplit_once('.')
                    .is_none_or(|(owner, _)| !namespaces.contains(owner))
            })
            .collect();
        globals.extend(base.globals().clone());
        base.with_globals(globals)
    };
    let index = crate::script::project::index::StoryIndex::new(&sources).ok();
    let prepared_by_path: BTreeMap<String, hiraku_script::ScriptSource> = compiled_sources
        .iter()
        .filter(|src| !src.path.starts_with("embedded://"))
        .map(|src| (src.path.clone(), src.clone()))
        .collect();
    let ui_stubs: BTreeMap<String, hiraku_script::ScriptSource> = compiled_sources
        .iter()
        .filter(|src| ui_module_paths.contains(&src.path))
        .map(|src| {
            (
                src.path.clone(),
                crate::script::ui_contracts::story_stub_for_ui_module(src),
            )
        })
        .collect();
    for (entry_path, entry_fn) in ui_entries {
        let entry_sources: Vec<hiraku_script::ScriptSource> = if let Some(selected) = index
            .as_ref()
            .and_then(|idx| idx.ui_sources_for(&sources, &entry_path).ok())
        {
            let mut list = vec![
                crate::script::stdlib::ui_types_source(crate::authoring::ScriptDomain::Ui),
                ui_stdlib_source(),
                crate::script::stdlib::profile_source(crate::authoring::ScriptDomain::Ui),
            ];
            for (id, stub_only) in selected {
                let src = &sources[id];
                if stub_only {
                    if let Some(stub) = ui_stubs.get(&src.path) {
                        list.push(stub.clone());
                    } else {
                        list.push(crate::script::ui_contracts::ui_stub_for_story_module(src));
                    }
                } else if src.path == entry_path {
                    list.push(src.clone());
                } else if let Some(prepared) = prepared_by_path.get(&src.path) {
                    list.push(prepared.clone());
                }
            }
            list
        } else {
            compiled_sources.clone()
        };
        let policy = ui_project_policy(&entry_path, &entry_sources);
        if let Err(errors) = hiraku_ui::UiDocument::compile_function_checked_with_policy(
            &entry_path,
            Some(&entry_fn),
            entry_sources,
            &manifest,
            &policy,
        ) {
            diagnostics.extend(errors);
        }
    }
    diagnostics
}

/// Fast single-entry UI validation for interactive authoring (e.g. UI Editor).
///
/// Only parses `entry_path` and its transitive UI/declaration `@` closure via
/// `StoryIndex::ui_sources_for`, avoiding full-project Story compilation and
/// avoiding checking unrelated UI screens.
pub(crate) fn check_ui_entry_project_source(
    entry_path: &str,
    sources: &[hiraku_script::ScriptSource],
) -> Vec<hiraku_script::Diagnostic> {
    check_ui_entry_project_source_with_modules(
        entry_path,
        sources,
        &crate::script::custom_modules::CustomNativeModules::default(),
    )
}

pub(crate) fn check_ui_entry_project_source_with_modules(
    entry_path: &str,
    sources: &[hiraku_script::ScriptSource],
    modules: &crate::script::custom_modules::CustomNativeModules,
) -> Vec<hiraku_script::Diagnostic> {
    let Some(entry_src) = sources.iter().find(|s| s.path == entry_path) else {
        return Vec::new();
    };
    let parsed = match hiraku_script::parse_program(&entry_src.source) {
        Ok(program) => program,
        Err(errors) => {
            let source_id = hiraku_script::SourceId::new(&entry_src.path);
            return errors.iter().map(|e| e.diagnostic(source_id.clone())).collect();
        }
    };
    let ui_fns = hiraku_ui::exported_ui_functions(&parsed);
    let selected = match crate::script::project::index::StoryIndex::new(sources)
        .and_then(|idx| idx.ui_sources_for(sources, entry_path))
    {
        Ok(selected) => selected,
        Err(err) => {
            return vec![hiraku_script::Diagnostic::error(err)];
        }
    };
    let mut entry_sources = vec![
        crate::script::stdlib::ui_types_source(crate::authoring::ScriptDomain::Ui),
        ui_stdlib_source(),
        crate::script::stdlib::profile_source(crate::authoring::ScriptDomain::Ui),
    ];
    let mut namespaces = std::collections::BTreeSet::new();
    for (id, stub_only) in selected {
        let src = &sources[id];
        if let Ok(mod_name) = hiraku_script::project::canonical_module_name(&src.path) {
            namespaces.insert(std::sync::Arc::<str>::from(mod_name));
        }
        if stub_only {
            if crate::script::ui_contracts::is_ui_module_source(&src.source) {
                entry_sources.push(crate::script::ui_contracts::story_stub_for_ui_module(src));
            } else {
                entry_sources.push(crate::script::ui_contracts::ui_stub_for_story_module(src));
            }
        } else if src.path == entry_path
            || crate::script::ui_contracts::is_ui_module_source(&src.source)
            || crate::script::ui_contracts::is_ui_compatible_declaration_module(&src.source)
        {
            entry_sources.push(src.clone());
        } else {
            entry_sources.push(crate::script::ui_contracts::ui_stub_for_story_module(src));
        }
    }
    let values = UiContext::default().with_custom_modules(modules.clone());
    let manifest = super::registration::registry_with_models(&values, |name| {
        name.rsplit_once('.')
            .is_none_or(|(owner, _)| !namespaces.contains(owner))
    })
    .manifest();
    let policy = ui_project_policy(entry_path, &entry_sources);
    let mut diagnostics = Vec::new();
    if ui_fns.is_empty() {
        if let Err(errors) = hiraku_ui::UiDocument::compile_function_checked_with_policy(
            entry_path,
            None,
            entry_sources,
            &manifest,
            &policy,
        ) {
            diagnostics.extend(errors);
        }
    } else {
        for entry_fn in ui_fns {
            if let Err(errors) = hiraku_ui::UiDocument::compile_function_checked_with_policy(
                entry_path,
                Some(&entry_fn),
                entry_sources.clone(),
                &manifest,
                &policy,
            ) {
                diagnostics.extend(errors);
            }
        }
    }
    diagnostics
}

pub(crate) fn collect_ui_texts(
    sources: Vec<hiraku_script::ScriptSource>,
    collector: &mut hiraku_script::TranslatableTextCollector,
) -> Result<(), String> {
    let mut story_models = StoryModelTypes::default();
    let _ = crate::script::project::compile_library_project_with_pass(
        sources.clone(),
        Some(&mut story_models),
    );
    let values = UiContext::default();
    let mut ui_paths = Vec::new();
    let mut compiled_sources = vec![
        crate::script::stdlib::ui_types_source(crate::authoring::ScriptDomain::Ui),
        ui_stdlib_source(),
        crate::script::stdlib::profile_source(crate::authoring::ScriptDomain::Ui),
    ];
    let mut namespaces = std::collections::BTreeSet::new();
    for src in &sources {
        if let Ok(mod_name) = hiraku_script::project::canonical_module_name(&src.path) {
            namespaces.insert(std::sync::Arc::<str>::from(mod_name));
        }
        if crate::script::ui_contracts::is_ui_module_source(&src.source) {
            ui_paths.push(src.path.clone());
            compiled_sources.push(src.clone());
        } else if crate::script::ui_contracts::is_ui_compatible_declaration_module(&src.source) {
            compiled_sources.push(src.clone());
        } else {
            compiled_sources.push(crate::script::ui_contracts::ui_stub_for_story_module(src));
        }
    }
    if ui_paths.is_empty() {
        return Ok(());
    }
    let base = super::registration::registry_with_models(&values, |name| {
        name.rsplit_once('.')
            .is_none_or(|(owner, _)| !namespaces.contains(owner))
    })
    .manifest();
    let mut globals: BTreeMap<String, ScriptType> = story_models
        .0
        .into_iter()
        .filter(|(name, _)| {
            name.rsplit_once('.')
                .is_none_or(|(owner, _)| !namespaces.contains(owner))
        })
        .collect();
    globals.extend(base.globals().clone());
    let manifest = base.with_globals(globals);
    let policy = ui_project_policy(&ui_paths[0], &compiled_sources);
    hiraku_script::compile_project_with_policy_and_hir_pass(
        compiled_sources,
        &manifest,
        &policy,
        collector,
    )
    .map_err(project_error_text)?;
    Ok(())
}

/// Offline validation uses the same compiler and entrypoint rules as mounting.
pub(crate) fn validate_ui_source(path: &str, source: &str) -> Result<(), String> {
    validate_ui_source_with_modules(
        path,
        source,
        &crate::script::custom_modules::CustomNativeModules::default(),
    )
}

pub(crate) fn validate_ui_source_with_modules(
    path: &str,
    source: &str,
    modules: &crate::script::custom_modules::CustomNativeModules,
) -> Result<(), String> {
    let diagnostics = check_ui_source_with_modules(path, source, modules);
    if diagnostics.is_empty() {
        return Ok(());
    }
    let mut sources = hiraku_script::SourceMap::new();
    sources.insert(path, source);
    Err(hiraku_script::render_diagnostics(
        &diagnostics,
        &sources,
        RenderOptions::plain(),
    ))
}

#[cfg(test)]
pub(crate) fn check_ui_source(path: &str, source: &str) -> Vec<hiraku_script::Diagnostic> {
    check_ui_source_with_modules(
        path,
        source,
        &crate::script::custom_modules::CustomNativeModules::default(),
    )
}

pub(crate) fn check_ui_source_with_modules(
    path: &str,
    source: &str,
    modules: &crate::script::custom_modules::CustomNativeModules,
) -> Vec<hiraku_script::Diagnostic> {
    let sources = ui_sources(path, source);
    let manifest = authoring_api_with_modules(modules).0;
    let policy = ui_project_policy(path, &sources);
    let ui_fns = hiraku_script::parse_program(source)
        .map(|p| hiraku_ui::exported_ui_functions(&p))
        .unwrap_or_default();
    if ui_fns.is_empty() {
        return hiraku_ui::UiDocument::compile_function_checked_with_policy(
            path,
            None,
            sources,
            &manifest,
            &policy,
        )
        .err()
        .unwrap_or_default();
    }
    let mut diagnostics = Vec::new();
    for func in ui_fns {
        if let Err(errors) = hiraku_ui::UiDocument::compile_function_checked_with_policy(
            path,
            Some(&func),
            sources.clone(),
            &manifest,
            &policy,
        ) {
            diagnostics.extend(errors);
        }
    }
    diagnostics
}

fn is_immutable_scalar(value: &Value) -> bool {
    matches!(
        value,
        Value::Unit
            | Value::Null
            | Value::Bool(_)
            | Value::Int(_)
            | Value::UInt(_)
            | Value::Number(_)
            | Value::Duration(_)
            | Value::String(_)
    )
}

pub(crate) fn has_uninitialized_module_dependencies(
    program: &hiraku_script::LinkedProgram,
    modules: &std::collections::BTreeSet<u32>,
    initialized_modules: &std::collections::BTreeSet<String>,
) -> bool {
    for &module_id in modules {
        let Some(module) = program.modules.get(module_id as usize) else {
            return true;
        };
        for dep_id in module.initialization_order() {
            let Some(dep) = program.modules.get(dep_id.0 as usize) else {
                return true;
            };
            if let Some(name) = dep.name.as_deref()
                && !initialized_modules.contains(name)
            {
                return true;
            }
        }
    }
    false
}

/// Per-render reusable `LinkedVm` retaining already-imported globals and its
/// `ObjectHeap` across nested `closure_children` and `evaluate_binding_value` calls.
pub(super) struct UiRenderVm {
    vm: LinkedVm,
    loaded_globals: std::collections::BTreeSet<String>,
    missing_readonly_globals: std::collections::BTreeSet<String>,
    all_loaded: bool,
}

impl UiRenderVm {
    fn new(vm: LinkedVm) -> Self {
        Self {
            vm,
            loaded_globals: std::collections::BTreeSet::new(),
            missing_readonly_globals: std::collections::BTreeSet::new(),
            all_loaded: false,
        }
    }

    fn ensure_global_loaded(
        &mut self,
        context: &UiVmContext,
        name: &str,
    ) -> Result<(), UiVmError> {
        if name.starts_with('\0')
            || self.loaded_globals.contains(name)
            || self.missing_readonly_globals.contains(name)
        {
            return Ok(());
        }
        let value = if let Some(value) = context.library_globals.get(name) {
            Some(value.clone())
        } else if let Some(value) = context.local_globals.get(name) {
            Some(value.clone())
        } else {
            cached_story_global(context, name)
        };
        let read_only =
            !context.owned_globals.contains(name) && !context.library_names.contains(name);
        if let Some(value) = value {
            self.vm
                .load_global(name, value, read_only)
                .map_err(|error| UiVmError::Runtime(error.to_string()))?;
            self.loaded_globals.insert(name.to_owned());
        } else if read_only {
            self.missing_readonly_globals.insert(name.to_owned());
        }
        Ok(())
    }

    fn ensure_all_globals_loaded(&mut self, context: &UiVmContext) -> Result<(), UiVmError> {
        if self.all_loaded {
            return Ok(());
        }
        for name in context.values.story_values().keys() {
            if !context.library_names.contains(name) {
                self.ensure_global_loaded(context, name)?;
            }
        }
        for builtin in ["input", "history", "time"] {
            self.ensure_global_loaded(context, builtin)?;
        }
        for name in context.local_globals.keys() {
            self.ensure_global_loaded(context, name)?;
        }
        for name in context.library_globals.keys() {
            self.ensure_global_loaded(context, name)?;
        }
        self.all_loaded = true;
        Ok(())
    }
}

fn collect_nodes_with_reusable_vm(
    render_vm: &mut UiRenderVm,
    registry: &NativeRegistry<UiVmContext>,
    context: &mut UiVmContext,
    owned: &std::collections::BTreeSet<String>,
) -> Result<Vec<UiNodeHandle>, UiVmError> {
    if &context.symbols != render_vm.vm.symbols() {
        context.symbols = render_vm.vm.symbols().clone();
    }
    if render_vm.vm.initialized_modules() != &context.initialized_modules {
        render_vm
            .vm
            .set_initialized_modules(context.initialized_modules.clone());
    }
    let mut nodes = Vec::new();
    let mut committed_node = context.next_node;
    let state = hiraku_ui::compose_prepared(
        &mut render_vm.vm,
        registry,
        context,
        owned,
        100_000,
        |context| {
            nodes.extend(((committed_node + 1)..=context.next_node).map(UiNodeHandle));
            committed_node = context.next_node;
        },
    )
    .map_err(|error| match error {
        hiraku_ui::CompositionError::Native(NativeError::WouldBlock) => UiVmError::Preparing,
        error => UiVmError::Runtime(error.to_string()),
    })?;
    if let Some(state) = state {
        for (name, value) in state {
            render_vm.loaded_globals.insert(name.clone());
            if context.library_names.contains(&name) {
                context.library_globals.insert(name, value);
            } else {
                context.local_globals.insert(name, value);
            }
        }
    }
    if render_vm.vm.initialized_modules().len() != context.initialized_modules.len() {
        context.initialized_modules = render_vm.vm.initialized_modules().clone();
    }
    Ok(nodes)
}

fn collect_nodes_reusing(
    render_vm: &mut UiRenderVm,
    registry: &NativeRegistry<UiVmContext>,
    context: &mut UiVmContext,
) -> Result<Vec<UiNodeHandle>, UiVmError> {
    render_vm.ensure_all_globals_loaded(context)?;
    let owned: std::collections::BTreeSet<String> = context
        .owned_globals
        .union(&context.library_names)
        .cloned()
        .collect();
    collect_nodes_with_reusable_vm(render_vm, registry, context, &owned)
}

fn collect_nodes_for_access_reusing(
    render_vm: &mut UiRenderVm,
    access: &hiraku_ui::CallableAccess,
    program: &hiraku_script::LinkedProgram,
    registry: &NativeRegistry<UiVmContext>,
    context: &mut UiVmContext,
) -> Result<Vec<UiNodeHandle>, UiVmError> {
    if access.opaque
        || has_uninitialized_module_dependencies(
            program,
            &access.modules,
            &context.initialized_modules,
        )
    {
        return collect_nodes_reusing(render_vm, registry, context);
    }
    for name in access.all_globals() {
        render_vm.ensure_global_loaded(context, name)?;
    }
    let mut owned = std::collections::BTreeSet::new();
    for name in access.all_globals() {
        if context.owned_globals.contains(name) || context.library_names.contains(name) {
            let needs_export = access.writes.contains(name)
                || context
                    .library_globals
                    .get(name)
                    .or_else(|| context.local_globals.get(name))
                    .is_none_or(|value| !is_immutable_scalar(value));
            if needs_export {
                owned.insert(name.clone());
            }
        }
    }
    collect_nodes_with_reusable_vm(render_vm, registry, context, &owned)
}

fn collect_nodes_for_callable_reusing(
    render_vm: &mut UiRenderVm,
    callable: &Value,
    program: &hiraku_script::LinkedProgram,
    registry: &NativeRegistry<UiVmContext>,
    context: &mut UiVmContext,
) -> Result<Vec<UiNodeHandle>, UiVmError> {
    let access = context
        .document
        .as_ref()
        .map(|doc| doc.callable_access(callable))
        .unwrap_or_else(|| {
            std::sync::Arc::new(hiraku_ui::analyze_callable_access(program, callable, false))
        });
    collect_nodes_for_access_reusing(render_vm, &access, program, registry, context)
}

fn collect_nodes_with_globals(
    mut vm: LinkedVm,
    registry: &NativeRegistry<UiVmContext>,
    context: &mut UiVmContext,
    globals: &BTreeMap<String, Value>,
    owned: &std::collections::BTreeSet<String>,
) -> Result<Vec<UiNodeHandle>, UiVmError> {
    if &context.symbols != vm.symbols() {
        context.symbols = vm.symbols().clone();
    }
    vm.set_initialized_modules(context.initialized_modules.clone());
    let mut nodes = Vec::new();
    let mut committed_node = context.next_node;
    let state = hiraku_ui::compose(
        &mut vm,
        registry,
        context,
        globals,
        owned,
        100_000,
        |context| {
            nodes.extend(((committed_node + 1)..=context.next_node).map(UiNodeHandle));
            committed_node = context.next_node;
        },
    )
    .map_err(|error| match error {
        hiraku_ui::CompositionError::Native(NativeError::WouldBlock) => UiVmError::Preparing,
        error => UiVmError::Runtime(error.to_string()),
    })?;
    for (name, value) in state {
        if context.library_names.contains(&name) {
            context.library_globals.insert(name, value);
        } else {
            context.local_globals.insert(name, value);
        }
    }
    if vm.initialized_modules().len() != context.initialized_modules.len() {
        context.initialized_modules = vm.initialized_modules().clone();
    }
    Ok(nodes)
}

fn collect_nodes(
    vm: LinkedVm,
    registry: &NativeRegistry<UiVmContext>,
    context: &mut UiVmContext,
) -> Result<Vec<UiNodeHandle>, UiVmError> {
    let globals = context_globals(context);
    let owned: std::collections::BTreeSet<String> = context
        .owned_globals
        .union(&context.library_names)
        .cloned()
        .collect();
    collect_nodes_with_globals(vm, registry, context, &globals, &owned)
}

fn collect_nodes_for_callable(
    vm: LinkedVm,
    callable: &Value,
    program: &hiraku_script::LinkedProgram,
    registry: &NativeRegistry<UiVmContext>,
    context: &mut UiVmContext,
) -> Result<Vec<UiNodeHandle>, UiVmError> {
    let access = context
        .document
        .as_ref()
        .map(|doc| doc.callable_access(callable))
        .unwrap_or_else(|| {
            std::sync::Arc::new(hiraku_ui::analyze_callable_access(program, callable, false))
        });
    if access.opaque
        || has_uninitialized_module_dependencies(
            program,
            &access.modules,
            &context.initialized_modules,
        )
    {
        return collect_nodes(vm, registry, context);
    }
    let needed: std::collections::BTreeSet<String> = access.all_globals().cloned().collect();
    let globals = context_globals_for_names(context, &needed);
    let owned: std::collections::BTreeSet<String> = needed
        .iter()
        .filter(|name| {
            (context.owned_globals.contains(*name) || context.library_names.contains(*name))
                && (access.writes.contains(*name)
                    || globals
                        .get(*name)
                        .is_none_or(|value| !is_immutable_scalar(value)))
        })
        .cloned()
        .collect();
    collect_nodes_with_globals(vm, registry, context, &globals, &owned)
}

pub(crate) fn closure_children(
    closure: Option<UiVoidCallable>,
    program: &hiraku_script::LinkedProgram,
    registry: &NativeRegistry<UiVmContext>,
    context: &mut UiVmContext,
) -> Result<Vec<UiNodeHandle>, UiVmError> {
    let Some(closure) = closure else {
        return Ok(Vec::new());
    };
    closure_children_with_args(closure.0, Vec::new(), program, registry, context)
}

pub(crate) fn closure_children_with_args(
    callable: HksCallable,
    arguments: Vec<Value>,
    program: &hiraku_script::LinkedProgram,
    registry: &NativeRegistry<UiVmContext>,
    context: &mut UiVmContext,
) -> Result<Vec<UiNodeHandle>, UiVmError> {
    let callable = callable.into_value();
    if let Some(mut render_vm) = context.render_vm.take() {
        let result = if std::sync::Arc::ptr_eq(&program.modules, &render_vm.vm.program().modules) {
            let access = context
                .document
                .as_ref()
                .map(|doc| doc.callable_access(&callable))
                .unwrap_or_else(|| {
                    std::sync::Arc::new(hiraku_ui::analyze_callable_access(
                        program, &callable, false,
                    ))
                });
            render_vm
                .vm
                .reset_for_owned_callable(callable, arguments)
                .map_err(|error| UiVmError::Runtime(error.to_string()))
                .and_then(|()| {
                    collect_nodes_for_access_reusing(
                        &mut render_vm,
                        &access,
                        program,
                        registry,
                        context,
                    )
                })
        } else {
            LinkedVm::from_callable(program.clone(), &callable, arguments)
                .map_err(|error| UiVmError::Runtime(error.to_string()))
                .and_then(|vm| {
                    collect_nodes_for_callable(vm, &callable, program, registry, context)
                })
        };
        context.render_vm = Some(render_vm);
        return result;
    }
    let vm = LinkedVm::from_callable(program.clone(), &callable, arguments)
        .map_err(|error| UiVmError::Runtime(error.to_string()))?;
    collect_nodes_for_callable(vm, &callable, program, registry, context)
}

#[cfg(test)]
pub(crate) fn evaluate_ui_callback(
    callback: &UiCallback,
    globals: &BTreeMap<String, Value>,
    models: &crate::ui::UiModels,
) -> Result<(Vec<UiEffect>, BTreeMap<String, Value>), UiVmError> {
    evaluate_ui_callback_with_args(callback, globals, models, Vec::new())
}

fn cached_story_global(context: &UiVmContext, name: &str) -> Option<Value> {
    if let Some(cached) = context.story_hks_cache.borrow().get(name) {
        return Some(cached.clone());
    }
    if name == "time" {
        let value = Value::Map(hiraku_script::IndexMap::from([
            (
                "elapsedSeconds".to_string(),
                Value::Duration(ScriptDuration::ZERO),
            ),
            (
                "unixSeconds".to_string(),
                Value::Duration(ScriptDuration::ZERO),
            ),
        ]));
        context
            .story_hks_cache
            .borrow_mut()
            .insert(name.to_owned(), value.clone());
        return Some(value);
    }
    if !context.library_names.contains(name)
        && let Some(stored) = context.values.story_values().get(name)
    {
        let value = stored_to_hks(stored);
        context
            .story_hks_cache
            .borrow_mut()
            .insert(name.to_owned(), value.clone());
        return Some(value);
    }
    if name == "input" {
        let value = stored_to_hks(&crate::input::policy::InputMode::default().model());
        context
            .story_hks_cache
            .borrow_mut()
            .insert(name.to_owned(), value.clone());
        return Some(value);
    }
    if name == "history" {
        let value = stored_to_hks(&crate::scene::initial_history_model(None));
        context
            .story_hks_cache
            .borrow_mut()
            .insert(name.to_owned(), value.clone());
        return Some(value);
    }
    None
}

pub(crate) fn context_globals_for_names(
    context: &UiVmContext,
    names: &std::collections::BTreeSet<String>,
) -> BTreeMap<String, Value> {
    let mut globals = BTreeMap::new();
    for name in names {
        if let Some(value) = context.library_globals.get(name) {
            globals.insert(name.clone(), value.clone());
        } else if let Some(value) = context.local_globals.get(name) {
            globals.insert(name.clone(), value.clone());
        } else if let Some(value) = cached_story_global(context, name) {
            globals.insert(name.clone(), value);
        }
    }
    globals
}

pub(super) fn context_globals(context: &UiVmContext) -> BTreeMap<String, Value> {
    context_globals_matching(context, |_| true)
}

pub(crate) fn context_globals_matching(
    context: &UiVmContext,
    required: impl Fn(&str) -> bool,
) -> BTreeMap<String, Value> {
    let mut globals = BTreeMap::new();
    for name in context.values.story_values().keys() {
        if required(name)
            && !context.library_names.contains(name)
            && let Some(value) = cached_story_global(context, name)
        {
            globals.insert(name.clone(), value);
        }
    }
    for builtin in ["input", "history", "time"] {
        if required(builtin)
            && let Some(value) = cached_story_global(context, builtin)
        {
            if builtin == "time" {
                globals.insert(builtin.to_string(), value);
            } else {
                globals.entry(builtin.to_string()).or_insert(value);
            }
        }
    }
    globals.extend(
        context
            .local_globals
            .iter()
            .filter(|(name, _)| required(name))
            .map(|(name, value)| (name.clone(), value.clone())),
    );
    globals.extend(
        context
            .library_globals
            .iter()
            .map(|(name, value)| (name.clone(), value.clone())),
    );
    globals
}

pub(crate) fn stored_to_hks(value: &StoredValue) -> Value {
    match value {
        StoredValue::Bool(value) => Value::Bool(*value),
        StoredValue::Int(value) => Value::Int(*value),
        StoredValue::UInt(value) => Value::UInt(*value),
        StoredValue::Float(value) => Value::Number(*value),
        StoredValue::Duration(value) => Value::Duration(*value),
        StoredValue::String(value) => Value::String(value.clone()),
        StoredValue::Array(values) => Value::List(values.iter().map(stored_to_hks).collect()),
        StoredValue::Map(values) => Value::Map(
            values
                .iter()
                .map(|(name, value)| (name.clone(), stored_to_hks(value)))
                .collect(),
        ),
    }
}

/// Host reads subscribe to service revisions, never script-visible globals.
fn ui_native_service(name: &str, capability: Option<&str>) -> Option<&'static str> {
    if name.starts_with("display.") || name == "inputDevice.touchAvailable" { return Some("preferences"); }
    if name == "fonts.fixedPitchFamilies" || name == "fonts.measureWidth" { return Some("fonts"); }
    if name.starts_with("localization") || name == "choiceOptions" { return Some("localization"); }
    if name == "audio.currentMusic" { return Some("music"); }
    if name == "storage.peekSlot" { return Some("slotView"); }
    if name.starts_with("profile.") {
        return Some("profile");
    }
    if name.starts_with("playback.") {
        return Some("preferences");
    }
    if capability == Some("storage.read") {
        return Some("storage");
    }
    match name {
        "preferences.masterVolume"
        | "preferences.speechAvailable"
        | "preferences.speakUnvoiced"
        | "preferences.textInterval"
        | "preferences.highlightRead"
        | "preferences.skipUnread"
        | "preferences.forceSkipUnread"
        | "preferences.skipAfterChoice"
        | "preferences.autoAfterChoice"
        | "preferences.autoSkipRead"
        | "preferences.skipTimeScale"
        | "preferences.textOnlySkip"
        | "preferences.autoVoice"
        | "preferences.theater"
        | "preferences.autoDelay"
        | "preferences.fullscreen"
        | "preferences.displayAvailable"
        | "preferences.renderScale"
        | "audio.bgmVolume"
        | "audio.voiceVolume"
        | "audio.sfxVolume"
        | "audio.characterVoiceVolume"
        | "audio.characterVoiceMuted"
        | "audio.voiceEnabled" => Some("preferences"),
        "clock.remaining" => Some("clock"),
        "time.local" | "time.utc" | "time.unixMillis" => Some("time"),
        _ => None,
    }
}

pub(crate) fn reactive_binding<T>(
    binding: &HksBinding<T>,
    program: &hiraku_script::LinkedProgram,
    context: &UiVmContext,
    registry: &NativeRegistry<UiVmContext>,
) -> PropertyComputation {
    let getter = binding.getter().value();
    let access = context
        .document
        .as_ref()
        .map(|doc| doc.callable_access(getter))
        .unwrap_or_else(|| {
            std::sync::Arc::new(hiraku_ui::analyze_callable_access(program, getter, false))
        });
    let uninitialized_deps = has_uninitialized_module_dependencies(
        program,
        &access.modules,
        &context.initialized_modules,
    );
    let effective_access = if uninitialized_deps && !access.opaque {
        let mut copy = (*access).clone();
        copy.opaque = true;
        std::borrow::Cow::Owned(copy)
    } else {
        std::borrow::Cow::Borrowed(access.as_ref())
    };
    let mut property = PropertyComputation::from_access(
        program.clone(),
        getter.clone(),
        &effective_access,
        |builtin| {
            if registry.effect(builtin) == Some(hiraku_script::NativeEffect::Pure)
                || registry.name(builtin) == Some("system::get#locale")
            {
                return Some(Default::default());
            }
            let service = registry
                .name(builtin)
                .and_then(|name| ui_native_service(name, registry.required_capability(builtin)));
            if let Some(service) = service {
                // NUL cannot occur in authored identifiers. The VM only loads
                // declared globals, so these revision stamps remain host metadata.
                return Some([format!("\0service/{service}")].into());
            }
            None
        },
        [
            "profile",
            "storage",
            "preferences",
            "clock",
            "time",
            "fonts",
            "localization",
            "music",
        ]
        .into_iter()
        .map(|service| format!("\0service/{service}")),
        |needed| match needed {
            Some(names) => context_globals_for_names(context, names),
            None => context_globals(context),
        },
    );
    property.initialized_modules = context.initialized_modules.clone();
    for name in &property.dependencies {
        if let Some(service) = name.strip_prefix("\0service/") {
            property.globals.insert(
                name.clone(),
                Value::Int(context.values.service_revision(service) as i64),
            );
        }
    }
    property
}

pub(crate) fn evaluate_binding_value(
    binding: &PropertyComputation,
    registry: &NativeRegistry<UiVmContext>,
    context: &mut UiVmContext,
) -> Result<Value, UiVmError> {
    let owner = match &binding.getter {
        Value::Function { module, .. } | Value::Closure { module, .. } => module.unwrap_or(0),
        _ => 0,
    };
    if let Some(module) = binding.program.modules.get(owner as usize) {
        let target_symbols = &module.execution_bytecode().symbols;
        if &context.symbols != target_symbols {
            context.symbols = target_symbols.clone();
        }
    }
    if let Some(mut render_vm) = context.render_vm.take() {
        let target_module = match &binding.getter {
            Value::Function {
                module: Some(owner_id),
                symbol,
            } => binding
                .program
                .modules
                .get(*owner_id as usize)
                .and_then(|source| {
                    if source.execution_bytecode().function_index(*symbol).is_some() {
                        Some(*owner_id)
                    } else if let Some(hiraku_script::LinkedFunction::Script { module, .. }) =
                        source.resolve_execution(*symbol)
                    {
                        Some(module.0)
                    } else {
                        None
                    }
                }),
            Value::Closure {
                module: Some(owner_id),
                ..
            } => Some(*owner_id),
            _ => None,
        };
        let can_reuse = std::sync::Arc::ptr_eq(
            &binding.program.modules,
            &render_vm.vm.program().modules,
        ) && target_module.is_some_and(|entry_id| {
            binding
                .program
                .modules
                .get(entry_id as usize)
                .is_some_and(|module| {
                    module.initialization_order().iter().all(|dep_id| {
                        binding
                            .program
                            .modules
                            .get(dep_id.0 as usize)
                            .and_then(|dep| dep.name.as_deref())
                            .is_some_and(|name| {
                                render_vm.vm.initialized_modules().contains(name)
                            })
                    })
                })
        });
        if can_reuse {
            let result = (|| {
                for (name, value) in &binding.globals {
                    if name.starts_with('\0') || render_vm.loaded_globals.contains(name) {
                        continue;
                    }
                    let read_only = !context.owned_globals.contains(name)
                        && !context.library_names.contains(name);
                    render_vm
                        .vm
                        .load_global(name, value.clone(), read_only)
                        .map_err(|error| UiVmError::Runtime(error.to_string()))?;
                    render_vm.loaded_globals.insert(name.clone());
                }
                render_vm
                    .vm
                    .reset_for_callable(&binding.getter, Vec::new())
                    .map_err(|error| UiVmError::Runtime(error.to_string()))?;
                render_vm
                    .vm
                    .with_read_only_invocation(|vm| {
                        PropertyComputation::run_on_vm(vm, registry, context, 100_000)
                    })
                    .map_err(|error| match error {
                        hiraku_ui::PropertyError::Native(NativeError::WouldBlock) => {
                            UiVmError::Preparing
                        }
                        error => UiVmError::Runtime(error.to_string()),
                    })
            })();
            context.render_vm = Some(render_vm);
            return result;
        }
        context.render_vm = Some(render_vm);
    }
    binding
        .evaluate(registry, context, 100_000)
        .map_err(|error| match error {
            hiraku_ui::PropertyError::Native(NativeError::WouldBlock) => UiVmError::Preparing,
            error => UiVmError::Runtime(error.to_string()),
        })
}
pub(crate) fn refresh_ui_property_models(
    binding: &mut PropertyComputation,
    models: &crate::ui::UiModels,
) -> bool {
    let revision = models.revision();
    if binding.synced_models_revision == revision {
        return false;
    }
    let mut changed = false;
    for name in &binding.dependencies {
        let next = if let Some(service) = name.strip_prefix("\0service/") {
            Some(Value::Int(models.property_service_revision(service) as i64))
        } else {
            models.get(name).map(stored_to_hks)
        };
        if let Some(next) = next
            && binding.globals.get(name) != Some(&next)
        {
            binding.globals.insert(name.clone(), next);
            changed = true;
        }
    }
    binding.synced_models_revision = revision;
    changed
}

/// Per-system registry: immutable native definitions are reused, while each
/// evaluation keeps its own VM/context and cannot leak state to another UI.
pub(crate) struct UiPropertyEvaluator {
    registry: NativeRegistry<UiVmContext>,
}

impl Default for UiPropertyEvaluator {
    fn default() -> Self {
        Self {
            registry: ui_registry(&UiContext::default()),
        }
    }
}

impl UiPropertyEvaluator {
    pub(crate) fn evaluate(
        &self,
        binding: &PropertyComputation,
        models: &crate::ui::UiModels,
    ) -> Result<Value, UiVmError> {
        let mut values = UiContext::default();
        values.update_selected_services(models, &binding.dependencies);
        let custom_registry = models.custom_modules.ui_registry();
        let registry: &NativeRegistry<UiVmContext> = custom_registry
            .as_deref()
            .unwrap_or(&self.registry);
        let mut context = UiVmContext::new(values, TermCatalog::default());
        context.read_mode = crate::storage::ui_queries::ReadMode::Prepare;
        if binding.synced_models_revision == models.revision() {
            return evaluate_binding_value(binding, registry, &mut context);
        }
        let mut binding = binding.clone();
        for name in &binding.dependencies {
            if let Some(value) = models.get(name) {
                binding.globals.insert(name.clone(), stored_to_hks(value));
            }
        }
        evaluate_binding_value(&binding, registry, &mut context)
    }
}

#[cfg(test)]
pub(crate) fn evaluate_ui_reactive_binding(
    binding: &PropertyComputation,
    models: &crate::ui::UiModels,
) -> Result<Value, UiVmError> {
    let mut binding = binding.clone();
    binding.synced_models_revision = u64::MAX;
    UiPropertyEvaluator::default().evaluate(&binding, models)
}

#[cfg(test)]
mod sync_cached_recompose_tests {
    use super::*;
    use crate::ui::ScreenNode;

    fn mount(source: &str) -> ScreenSpec {
        evaluate_ui_component_named_with_args(
            "memory://sync_cached.hks",
            source,
            UiContext::default(),
            &TextureCatalog::default(),
            &TermCatalog::default(),
            &[StoredValue::Map(BTreeMap::new())],
        )
        .unwrap()
    }

    #[test]
    fn can_try_sync_cached_recompose_matches_readonly_profile_and_storage_reads() {
        let pure = mount(r#"global var n = 0; box { if n > 0 { text("hi") } }"#)
            .composition
            .unwrap();
        assert!(!pure.requires_io());
        assert!(!pure.can_try_sync_cached_recompose());

        let callback_only = mount(
            r#"
            global var n = 0
            box {
                button { text("save") }.onClick { profile.write("n", n) }
            }
            "#,
        )
        .composition
        .unwrap();
        assert!(!callback_only.requires_io());
        assert!(!callback_only.can_try_sync_cached_recompose());

        let readonly_profile = mount(
            r#"
            global var show = false
            box { if show { text(profile.read("lang") ?: "en") } }
            "#,
        )
        .composition
        .unwrap();
        assert!(readonly_profile.requires_io());
        assert!(readonly_profile.can_try_sync_cached_recompose());

        let mutating_profile = mount(
            r#"
            global var show = false
            box {
                if show {
                    profile.write("lang", "ja")
                    text(profile.read("lang") ?: "en")
                }
            }
            "#,
        )
        .composition
        .unwrap();
        assert!(mutating_profile.requires_io());
        assert!(!mutating_profile.can_try_sync_cached_recompose());

        for storage_expr in [
            r#"storage.exists("slot1")"#,
            r#"storage.thumbnail("slot1") != null"#,
            r#"storage.problem("slot1") != null"#,
            r#"storage.details("slot1").title != """#,
        ] {
            let source = format!(
                r#"
                global var show = false
                box {{
                    if show {{
                        let _ = profile.read("lang") ?: "en"
                        if {storage_expr} {{ text("yes") }}
                    }}
                }}
                "#
            );
            let comp = mount(&source).composition.unwrap();
            assert!(comp.requires_io(), "{storage_expr} requires IO");
            assert!(
                comp.can_try_sync_cached_recompose(),
                "{storage_expr} must support sync RAM-cached recomposition"
            );
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn render_cached_returns_preparing_when_cold_and_succeeds_when_warm() {
        const CHILD: &str = "HIRAKU_UI_RENDER_CACHED_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let root = std::env::temp_dir()
                .join(format!("hiraku-ui-render-cached-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&root).unwrap();
            let test = format!(
                "{}::render_cached_returns_preparing_when_cold_and_succeeds_when_warm",
                module_path!().split_once("::").unwrap().1
            );
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &test, "--nocapture"])
                .current_dir(&root)
                .env(CHILD, "1")
                .status();
            let _ = std::fs::remove_dir_all(&root);
            assert!(status.unwrap().success());
            return;
        }

        let initial = mount(
            r#"
            global var show = false
            box {
                if show {
                    text(profile.read("greeting") ?: "fallback")
                }
            }
            "#,
        )
        .composition
        .unwrap();
        assert!(initial.can_try_sync_cached_recompose());

        // Cold cache must return Preparing (WouldBlock) without blocking or erroring.
        crate::storage::profile::invalidate_cache_for_test();
        let local = BTreeMap::from([("sync_cached.show".into(), Value::Bool(true))]);
        let cold = initial.render_cached(
            &local,
            &TextureCatalog::default(),
            &TermCatalog::default(),
        );
        assert!(
            matches!(cold, Err(UiVmError::Preparing)),
            "expected Preparing on cold profile cache, got {cold:?}"
        );

        // Warm cache + write succeeds synchronously in-frame and records profile reads.
        crate::storage::profile::warm().unwrap();
        crate::storage::profile::write_object(
            "greeting",
            &Value::String("hello-cached".into()),
            &Default::default(),
        )
        .unwrap();
        let warm = initial
            .render_cached(&local, &TextureCatalog::default(), &TermCatalog::default())
            .expect("warm profile cache must render synchronously");
        assert!(
            matches!(warm.root_children(), [ScreenNode::Text(node)] if node.text == "hello-cached"),
            "unexpected children: {:?}",
            warm.root_children()
        );
    }

    #[test]
    fn profile_snapshot_atomic_packing_handles_zero_and_sentinel_revisions() {
        let mut reads = ProfileReads::default();
        reads.record("lang".into(), Some(&Value::String("en".into())));
        let ProfileSubscription::Observed(snapshot) = ProfileSubscription::from(reads) else {
            panic!("expected Observed subscription");
        };

        // Initial UNCHECKED sentinel must evaluate even when revision == 0 or u64::MAX.
        let mut calls = 0usize;
        let changed = snapshot.changed(0, |_| {
            calls += 1;
            Ok(Some(Value::String("en".into())))
        });
        assert!(!changed);
        assert_eq!(calls, 1);

        // Repeat at revision 0 hits packed AtomicU64 cache without invoking closure.
        let changed_cached = snapshot.changed(0, |_| {
            calls += 1;
            Ok(Some(Value::String("ja".into())))
        });
        assert!(!changed_cached);
        assert_eq!(calls, 1);

        // New revision recomputes and caches `true`.
        let changed_next = snapshot.changed(7, |_| {
            calls += 1;
            Ok(Some(Value::String("ja".into())))
        });
        assert!(changed_next);
        assert_eq!(calls, 2);
        assert!(snapshot.changed(7, |_| {
            calls += 1;
            Ok(Some(Value::String("en".into())))
        }));
        assert_eq!(calls, 2);

        // Sentinel revision u64::MAX never returns a bogus result.
        let mut sentinel_reads = ProfileReads::default();
        sentinel_reads.record("k".into(), None);
        let ProfileSubscription::Observed(s2) = ProfileSubscription::from(sentinel_reads) else {
            panic!("expected Observed subscription");
        };
        assert!(!s2.changed(u64::MAX, |_| Ok(None)));
        assert!(s2.changed(u64::MAX - 2, |_| Ok(Some(Value::Int(1)))));
    }
}
