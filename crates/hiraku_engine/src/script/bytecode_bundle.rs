//! Precompiled bytecode bundle for HDP archives (`.hiraku/bytecode.bhson`).
//!
//! Packs the project's linked story program and precompiled UI documents into a
//! single compact binary payload so runtime startup and scene transitions
//! require zero `.hks` source files or on-device compilation.

mod wire;

use crate::script::{
    capabilities::story_manifest_with_modules,
    custom_modules::CustomNativeModules,
    project::{StoryProgram, compile_library_project_with_pass_and_modules},
    ui::UiContext,
    ui_vm::{
        StoryModelTypes, base_ui_manifest_hash_with_modules,
        compile_project_ui_documents_with_modules, ui_manifest_for_bundle,
    },
};
use hiraku_script::{
    BYTECODE_VERSION, LinkedProgram, ModuleId, ScriptSource, SerializedLinkedProgram,
};
use hiraku_ui::{SerializedUiDocument, UiDocument};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::Arc,
};

/// Canonical archive-relative path of the precompiled bytecode bundle inside HDP archives.
pub const BYTECODE_BUNDLE_PATH: &str = ".hiraku/bytecode.bhson";

const BUNDLE_FORMAT_VERSION: u32 = 2;

/// Bounded DoS limits for precompiled bytecode bundles.
///
/// Calibration:
/// - `max_bytes`: 256 MiB covers commercial VNs several times larger than
///   `project_mano` (~600 scripts, ~16 MiB `.hks` source) in compact `HKBC`
///   binary wire encoding while rejecting unbounded archives.
/// - `max_items`: 64M serde primitives/containers covers ~10x `project_atri`
///   and ~3x `project_mano` without materializing any intermediate `HsonValue`
///   DOM tree in memory.
/// - `max_depth`: 512 accommodates deeply nested `ScriptType` / instruction
///   structures while remaining well below `MAX_SAFE_DEPTH`.
const BUNDLE_WIRE_LIMITS: wire::WireLimits = wire::WireLimits {
    max_bytes: 256 * 1024 * 1024,
    max_items: 64 * 1024 * 1024,
    max_depth: 512,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct SerializedUiBundleEntry {
    pub entry_path: String,
    pub namespaces: Vec<String>,
    pub document: SerializedUiDocument,
}

pub(crate) struct CompiledUiBundle {
    pub documents: Vec<SerializedUiBundleEntry>,
    pub keys: BTreeMap<String, usize>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct BytecodeBundle {
    pub format_version: u32,
    pub bytecode_version: u16,
    pub story_manifest_hash: u64,
    pub ui_base_manifest_hash: u64,
    pub story: SerializedLinkedProgram,
    pub story_paths: BTreeMap<String, ModuleId>,
    pub ui_documents: Vec<SerializedUiBundleEntry>,
    pub ui_keys: BTreeMap<String, usize>,
}

pub(crate) struct LoadedUiBundleEntry {
    pub entry_path: String,
    pub namespaces: BTreeSet<Arc<str>>,
    pub document: SerializedUiDocument,
}

pub(crate) struct LoadedBytecodeBundle {
    pub story: LinkedProgram,
    pub story_paths: BTreeMap<String, ModuleId>,
    pub story_modules: BTreeMap<String, ModuleId>,
    pub ui_documents: BTreeMap<String, Arc<LoadedUiBundleEntry>>,
    pub ui_modules: BTreeMap<String, String>,
}

impl LoadedBytecodeBundle {
    pub(crate) fn story_entry(&self, entry: &str) -> Result<StoryProgram, String> {
        let module_id = self
            .story_paths
            .get(entry)
            .or_else(|| self.story_modules.get(entry))
            .or_else(|| {
                hiraku_script::project::canonical_module_name(entry)
                    .ok()
                    .and_then(|module| self.story_modules.get(&module))
            })
            .copied()
            .ok_or_else(|| {
                format!(
                    "precompiled bytecode bundle does not contain story script `{entry}`"
                )
            })?;
        Ok(StoryProgram::Project {
            program: self.story.clone(),
            entry: module_id,
        })
    }

    pub(crate) fn hydrate_ui_document(
        &self,
        component_ref: &str,
        values: &UiContext,
    ) -> Result<(String, Arc<UiDocument>), String> {
        let entry = self
            .ui_documents
            .get(component_ref)
            .or_else(|| {
                if hiraku_ui::parse_component_ref(component_ref).is_some() {
                    return None;
                }
                let module = hiraku_script::project::canonical_module_name(component_ref).ok()?;
                let key = self.ui_modules.get(&module)?;
                self.ui_documents.get(key)
            })
            .ok_or_else(|| {
                format!(
                    "precompiled bytecode bundle does not contain UI component `{component_ref}`"
                )
            })?;
        let manifest = Arc::new(ui_manifest_for_bundle(values, &entry.namespaces));
        let doc = UiDocument::from_serializable(entry.document.clone(), manifest)?;
        Ok((entry.entry_path.clone(), Arc::new(doc)))
    }
}

fn collect_project_hks_sources(root: &Path) -> Result<Vec<ScriptSource>, String> {
    let mut sources = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = std::fs::read_dir(&dir)
            .map_err(|err| format!("failed to read `{}`: {err}", dir.display()))?;
        for entry in entries {
            let entry = entry
                .map_err(|err| format!("failed to read entry in `{}`: {err}", dir.display()))?;
            let path = entry.path();
            let file_type = entry
                .file_type()
                .map_err(|err| format!("failed to stat `{}`: {err}", path.display()))?;
            if file_type.is_dir() {
                if path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with('.'))
                {
                    continue;
                }
                stack.push(path);
            } else if file_type.is_file()
                && path.extension().and_then(|ext| ext.to_str()) == Some("hks")
            {
                let rel = path
                    .strip_prefix(root)
                    .map_err(|err| err.to_string())?
                    .to_string_lossy()
                    .replace('\\', "/");
                let source = std::fs::read_to_string(&path)
                    .map_err(|err| format!("failed to read `{rel}`: {err}"))?;
                sources.push(ScriptSource {
                    path: rel,
                    namespace: None,
                    source,
                });
            }
        }
    }
    sources.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    Ok(sources)
}

fn render_project_errors(
    sources: &[ScriptSource],
    errors: Vec<hiraku_script::ProjectError>,
) -> String {
    let mut map = hiraku_script::SourceMap::new();
    let mut diagnostics = Vec::with_capacity(errors.len());
    for error in errors {
        let id = hiraku_script::SourceId::new(&error.path);
        if map.get(&id).is_none()
            && let Ok(i) = sources.binary_search_by(|s| s.path.cmp(&error.path))
        {
            map.insert(&error.path, &sources[i].source);
        }
        diagnostics.push(error.error.diagnostic(id));
    }
    hiraku_script::render_diagnostics(
        &diagnostics,
        &map,
        hiraku_script::RenderOptions::plain(),
    )
}

/// Compiles every story and UI `.hks` script under `root` into a serialized
/// `.hiraku/bytecode.bhson` bundle suitable for embedding in an HDP archive.
///
/// Raw `.hks` source text is stripped from debug metadata while retaining
/// module paths and exact precomputed fingerprints.
pub fn compile_project_bytecode_bundle(root: &Path) -> Result<Vec<u8>, String> {
    compile_project_bytecode_bundle_with_modules(root, &CustomNativeModules::default())
}

/// Same as [`compile_project_bytecode_bundle`], including host-registered
/// [`CustomNativeModules`] in the Story and UI compilation manifests.
pub fn compile_project_bytecode_bundle_with_modules(
    root: &Path,
    modules: &CustomNativeModules,
) -> Result<Vec<u8>, String> {
    let sources = collect_project_hks_sources(root)?;
    let mut story_models = StoryModelTypes::default();
    let compiled_story = compile_library_project_with_pass_and_modules(
        sources.clone(),
        Some(&mut story_models),
        modules,
    )
    .map_err(|errors| render_project_errors(&sources, errors))?;

    let story_paths: BTreeMap<String, ModuleId> = compiled_story
        .paths
        .iter()
        .filter(|(path, _)| !path.starts_with("embedded://"))
        .map(|(path, &id)| (path.clone(), id))
        .collect();

    let ui = compile_project_ui_documents_with_modules(&sources, story_models, modules)?;

    let bundle = BytecodeBundle {
        format_version: BUNDLE_FORMAT_VERSION,
        bytecode_version: BYTECODE_VERSION,
        story_manifest_hash: story_manifest_with_modules(modules).hash(),
        ui_base_manifest_hash: base_ui_manifest_hash_with_modules(modules),
        story: compiled_story.program.to_serializable(true),
        story_paths,
        ui_documents: ui.documents,
        ui_keys: ui.keys,
    };

    wire::to_vec_with_limits(&bundle, BUNDLE_WIRE_LIMITS)
        .map_err(|err| format!("failed to serialize bytecode bundle: {err}"))
}

fn prepend_root_to_program(root: &str, program: &mut SerializedLinkedProgram) {
    if root.is_empty() {
        return;
    }
    for module in &mut program.modules {
        if let Some(source) = &mut Arc::make_mut(&mut module.bytecode.debug).source
            && !source.path.starts_with("embedded://")
            && !source.path.starts_with(root)
        {
            source.path = format!("{root}{}", source.path);
        }
        if let Some(exec) = &mut module.execution_bytecode
            && let Some(source) = &mut Arc::make_mut(&mut exec.debug).source
            && !source.path.starts_with("embedded://")
            && !source.path.starts_with(root)
        {
            source.path = format!("{root}{}", source.path);
        }
    }
}

#[cfg(test)]
pub(crate) fn load_bytecode_bundle(
    bytes: &[u8],
    root: &str,
) -> Result<LoadedBytecodeBundle, String> {
    load_bytecode_bundle_with_modules(bytes, root, &CustomNativeModules::default())
}

pub(crate) fn load_bytecode_bundle_with_modules(
    bytes: &[u8],
    root: &str,
    modules: &CustomNativeModules,
) -> Result<LoadedBytecodeBundle, String> {
    if bytes.starts_with(hiraku_script::bhson::MAGIC) {
        return Err(
            "precompiled bytecode bundle uses legacy BHSON v1 format; repack the HDP archive"
                .to_string(),
        );
    }
    let mut bundle: BytecodeBundle =
        wire::from_slice_with_limits(bytes, BUNDLE_WIRE_LIMITS)
            .map_err(|err| format!("failed to decode precompiled bytecode bundle: {err}"))?;

    if bundle.format_version != BUNDLE_FORMAT_VERSION {
        return Err(format!(
            "unsupported bytecode bundle format v{} (runtime expects v{BUNDLE_FORMAT_VERSION}); repack the HDP archive",
            bundle.format_version
        ));
    }
    if bundle.bytecode_version != BYTECODE_VERSION {
        return Err(format!(
            "precompiled bytecode version v{} is incompatible with runtime v{BYTECODE_VERSION}; repack the HDP archive",
            bundle.bytecode_version
        ));
    }
    let expected_story_manifest = story_manifest_with_modules(modules);
    let expected_story_hash = expected_story_manifest.hash();
    if bundle.story_manifest_hash != expected_story_hash {
        return Err(
            "precompiled story bytecode was built for a different engine API version; repack the HDP archive"
                .to_string(),
        );
    }
    let expected_ui_hash = base_ui_manifest_hash_with_modules(modules);
    if bundle.ui_base_manifest_hash != expected_ui_hash {
        return Err(
            "precompiled UI bytecode was built for a different engine API version; repack the HDP archive"
                .to_string(),
        );
    }

    prepend_root_to_program(root, &mut bundle.story);
    let story = LinkedProgram::from_serializable(bundle.story, Arc::new(expected_story_manifest))?;

    let mut story_paths = BTreeMap::new();
    let mut story_modules = BTreeMap::new();
    for (rel, id) in bundle.story_paths {
        if let Ok(module) = hiraku_script::project::canonical_module_name(&rel) {
            story_modules.entry(module).or_insert(id);
        }
        story_paths.insert(format!("{root}{rel}"), id);
        if !root.is_empty() {
            story_paths.insert(rel, id);
        }
    }

    let loaded_docs: Vec<Arc<LoadedUiBundleEntry>> = bundle
        .ui_documents
        .into_iter()
        .map(|mut entry| {
            prepend_root_to_program(root, &mut entry.document.program);
            let full_entry_path = if root.is_empty() || entry.entry_path.starts_with(root) {
                entry.entry_path.clone()
            } else {
                format!("{root}{}", entry.entry_path)
            };
            Arc::new(LoadedUiBundleEntry {
                entry_path: full_entry_path,
                namespaces: entry.namespaces.into_iter().map(Arc::<str>::from).collect(),
                document: entry.document,
            })
        })
        .collect();

    let mut ui_documents = BTreeMap::new();
    let mut ui_modules = BTreeMap::new();
    for (key, idx) in bundle.ui_keys {
        let Some(loaded) = loaded_docs.get(idx) else {
            return Err(format!(
                "precompiled bytecode bundle references out-of-range UI document index {idx}"
            ));
        };
        // Component refs (`mod::fn`) stay root-independent; file-path keys are
        // also indexed with `root` prefix so both `ui/foo.hks` and `hdp://pkg/ui/foo.hks` resolve.
        if hiraku_ui::parse_component_ref(&key).is_none() {
            if let Ok(module) = hiraku_script::project::canonical_module_name(&key) {
                ui_modules.entry(module).or_insert_with(|| key.clone());
            }
            if !root.is_empty() {
                ui_documents.insert(format!("{root}{key}"), Arc::clone(loaded));
            }
        }
        ui_documents.insert(key, Arc::clone(loaded));
    }

    Ok(LoadedBytecodeBundle {
        story,
        story_paths,
        story_modules,
        ui_documents,
        ui_modules,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        glossary::TermCatalog,
        script::{
            project::{compile_library_project_with_pass, compile_story_program},
            story::{StoryRuntime, StoryRuntimeEvent},
            ui_vm::evaluate_ui_project_with_args,
        },
        texture::TextureCatalog,
        vfs::HdpVfs,
    };
    use hiraku_hdp::{FileOptions, PackOptions, StreamPackageBuilder};
    use std::fs;

    #[test]
    fn bytecode_hdp_runs_story_and_ui_without_any_hks_sources() {
        let dir = std::env::temp_dir().join(format!(
            "hiraku_bytecode_bundle_test_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let src_dir = dir.join("src");
        let pkg_dir = dir.join("pkg");
        fs::create_dir_all(src_dir.join("ui")).unwrap();
        fs::create_dir_all(&pkg_dir).unwrap();

        fs::write(
            src_dir.join("settings.hson"),
            r#".{ name: "BytecodeTest", startup: "startup.hks" }"#,
        )
        .unwrap();
        fs::write(
            src_dir.join("helpers.hks"),
            r#"global fn greeting() -> String { "Hello from bytecode!" }"#,
        )
        .unwrap();
        fs::write(
            src_dir.join("startup.hks"),
            r#"
let .{ greeting } = @helpers
"Narrator": greeting()
"#,
        )
        .unwrap();
        fs::write(
            src_dir.join("ui/hud.hks"),
            r#"
global fn view() -> UiNode {
    box {
        text("HUD Ready").position(10, 10).size(200, 40)
    }
}
"#,
        )
        .unwrap();

        let bundle_bytes =
            compile_project_bytecode_bundle(&src_dir).expect("bytecode bundle compiles");
        assert!(
            !bundle_bytes
                .windows(b"global fn greeting".len())
                .any(|w| w == b"global fn greeting"),
            "raw .hks source text must be stripped from bytecode bundle"
        );

        // Pack into an HDP archive containing ONLY settings.hson + .hiraku/bytecode.bhson (zero .hks!).
        let hdp_path = pkg_dir.join("game.hdp");
        let mut writer = StreamPackageBuilder::new(PackOptions::default()).unwrap();
        writer
            .add_reader(
                "settings.hson",
                fs::File::open(src_dir.join("settings.hson")).unwrap(),
                FileOptions {
                    bootstrap: true,
                    ..Default::default()
                },
            )
            .unwrap();
        writer
            .add_reader(
                BYTECODE_BUNDLE_PATH,
                bundle_bytes.as_slice(),
                FileOptions {
                    bootstrap: true,
                    ..Default::default()
                },
            )
            .unwrap();
        writer.write_to(&hdp_path).unwrap();

        // Mount the HDP package in an HdpArchiveStore with zero .hks files anywhere.
        let archive = hiraku_hdp::Archive::open(&hdp_path).expect("open hdp");
        let store = crate::vfs::HdpArchiveStore::default();
        store
            .publish(Arc::new(archive), hdp_path.clone())
            .expect("publish archive");
        let vfs = HdpVfs::new_with_config_and_store(
            "unused-bytecode-test-root",
            "hdp://game.hdp/settings.hson",
            "hdp://game.hdp/startup.hks",
            store,
        );
        assert!(
            vfs.list_files_with_suffix("hdp://game.hdp/", ".hks")
                .unwrap_or_default()
                .is_empty(),
            "archive must contain no .hks source files"
        );

        // Execute story script directly from precompiled bytecode!
        let story = compile_story_program(&vfs, "hdp://game.hdp/startup.hks")
            .expect("story loads from bytecode bundle");
        let mut runtime = StoryRuntime::new(story).expect("story runtime starts");
        let mut saw_text = false;
        for _ in 0..32 {
            match runtime.step().expect("story steps cleanly") {
                Some(StoryRuntimeEvent::Effect(effect)) => {
                    if format!("{effect:?}").contains("Hello from bytecode!") {
                        saw_text = true;
                        break;
                    }
                }
                Some(StoryRuntimeEvent::Completed(_)) => break,
                _ => {}
            }
        }
        assert!(saw_text, "expected dialogue from precompiled story bytecode");

        // Evaluate UI component directly from precompiled bytecode!
        let screen = evaluate_ui_project_with_args(
            &vfs,
            "ui.hud::view",
            UiContext::default(),
            &TextureCatalog::default(),
            &TermCatalog::default(),
            &[],
        )
        .expect("UI evaluates from bytecode bundle");
        assert!(
            format!("{screen:?}").contains("HUD Ready"),
            "expected precompiled UI node text in screen spec: {screen:?}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn packaged_hdp_navigates_and_preloads_hyphenated_scripts_via_goto_and_call() {
        use crate::{
            dependencies::ScriptDependencies,
            script::{
                capabilities::StoryEffect,
                navigation::{NavigationKind, resolve_navigation_path},
            },
        };
        use bevy::prelude::*;
        use hiraku_hdp::dependencies::{
            DEPENDENCY_MANIFEST, DEPENDENCY_VERSION, DependencyManifest, ResourceGraph,
            ResourceNode,
        };

        let dir = std::env::temp_dir().join(format!(
            "hiraku_hdp_hyphen_test_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let src_dir = dir.join("src");
        let pkg_dir = dir.join("pkg");
        fs::create_dir_all(src_dir.join("scripts/common")).unwrap();
        fs::create_dir_all(src_dir.join("ui")).unwrap();
        fs::create_dir_all(&pkg_dir).unwrap();

        fs::write(
            src_dir.join("settings.hson"),
            r#".{ name: "HyphenHdpTest", startup: "startup.hks" }"#,
        )
        .unwrap();
        fs::write(
            src_dir.join("scripts/common/unlock-book-ch01.hks"),
            r#"
"Narrator": "Unlocked Chapter 01!"
"#,
        )
        .unwrap();
        fs::write(
            src_dir.join("scripts/scn001-end.hks"),
            r#"
"Narrator": "Reached scn001-end!"
"#,
        )
        .unwrap();
        fs::write(
            src_dir.join("startup.hks"),
            r#"
story.call(@scripts.common.unlock_book_ch01)
story.goto(@scripts.scn001_end)
"#,
        )
        .unwrap();
        fs::write(
            src_dir.join("ui/load-grid.hks"),
            r#"
global fn view() -> UiNode {
    box {
        text("Load Grid Ready").position(10, 10).size(200, 40)
    }
}
"#,
        )
        .unwrap();

        let bundle_bytes =
            compile_project_bytecode_bundle(&src_dir).expect("bytecode bundle compiles");

        // Dependency manifest indexed by real hyphenated disk/archive paths, matching `hiraku_tools`.
        let dep_manifest = DependencyManifest {
            version: DEPENDENCY_VERSION,
            image_bytes: BTreeMap::from([
                ("bg/scn001-entry.png".into(), 4),
                ("bg/scn001-next.png".into(), 4),
                ("bg/unlock-ch01.png".into(), 4),
            ]),
            exports: BTreeMap::new(),
            resident: BTreeSet::new(),
            conservative: BTreeMap::new(),
            scripts: BTreeMap::new(),
            windows: BTreeMap::from([
                ("startup.hks".into(), ResourceGraph::default()),
                (
                    "scripts/common/unlock-book-ch01.hks".into(),
                    ResourceGraph {
                        entry: Some(0),
                        functions: BTreeMap::new(),
                        nodes: vec![ResourceNode {
                            span: [0, 32],
                            images: BTreeSet::from(["bg/unlock-ch01.png".into()]),
                            next: vec![],
                            calls: BTreeSet::new(),
                        }],
                    },
                ),
                (
                    "scripts/scn001-end.hks".into(),
                    ResourceGraph {
                        entry: Some(0),
                        functions: BTreeMap::new(),
                        nodes: vec![
                            ResourceNode {
                                span: [0, 16],
                                images: BTreeSet::from(["bg/scn001-entry.png".into()]),
                                next: vec![1],
                                calls: BTreeSet::new(),
                            },
                            ResourceNode {
                                span: [16, 32],
                                images: BTreeSet::from(["bg/scn001-next.png".into()]),
                                next: vec![],
                                calls: BTreeSet::new(),
                            },
                        ],
                    },
                ),
            ]),
        };
        let dep_bytes = hiraku_script::bhson::to_vec(&dep_manifest).expect("encode dep manifest");

        let hdp_path = pkg_dir.join("main.hdp");
        let mut writer = StreamPackageBuilder::new(PackOptions::default()).unwrap();
        writer
            .add_reader(
                "settings.hson",
                fs::File::open(src_dir.join("settings.hson")).unwrap(),
                FileOptions {
                    bootstrap: true,
                    ..Default::default()
                },
            )
            .unwrap();
        writer
            .add_reader(
                BYTECODE_BUNDLE_PATH,
                bundle_bytes.as_slice(),
                FileOptions {
                    bootstrap: true,
                    ..Default::default()
                },
            )
            .unwrap();
        writer
            .add_reader(
                DEPENDENCY_MANIFEST,
                dep_bytes.as_slice(),
                FileOptions {
                    bootstrap: true,
                    ..Default::default()
                },
            )
            .unwrap();
        writer.write_to(&hdp_path).unwrap();

        let archive = hiraku_hdp::Archive::open(&hdp_path).expect("open hdp");
        let store = crate::vfs::HdpArchiveStore::default();
        store
            .publish(Arc::new(archive), hdp_path.clone())
            .expect("publish archive");
        let vfs = Arc::new(HdpVfs::new_with_config_and_store(
            "unused-hyphen-hdp-root",
            "hdp://main.hdp/settings.hson",
            "hdp://main.hdp/startup.hks",
            store,
        ));

        // 1. Run `startup.hks` from the packaged `.hdp` archive and follow `story.call(@scripts.common.unlock_book_ch01)`.
        let startup_program =
            compile_story_program(&vfs, "hdp://main.hdp/startup.hks").expect("startup loads");
        let mut runtime = StoryRuntime::new(startup_program).expect("startup runtime");

        let call_nav = loop {
            match runtime.step().expect("step startup") {
                Some(StoryRuntimeEvent::Effect(StoryEffect::Navigate(req))) => break req,
                other => assert!(
                    !matches!(other, Some(StoryRuntimeEvent::Completed(_)) | None),
                    "expected story.call navigation, got {other:?}"
                ),
            }
        };
        assert_eq!(call_nav.kind, NavigationKind::Call);
        assert_eq!(call_nav.path, "scripts/common/unlock_book_ch01.hks");
        let call_target =
            resolve_navigation_path(&vfs, runtime.current_script(), &call_nav.path);
        assert_eq!(
            call_target,
            "hdp://main.hdp/scripts/common/unlock_book_ch01.hks"
        );

        // Verify `ScriptDependencies::prepare` resolves the hyphenated `story.call` target directly from the `.hdp` manifest!
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()))
            .init_asset::<Image>();
        let assets = app.world().resource::<AssetServer>().clone();
        let mut deps = ScriptDependencies::default();
        // Poll until async manifest load from the `.hdp` finishes (should not fail with missing script).
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            match deps.prepare(&vfs, &assets, &call_target) {
                Ok(_) if deps.protects("hdp://main.hdp/bg/unlock-ch01.png") => break,
                Ok(_) => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "manifest load for call_target timed out"
                    );
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                Err(err) => panic!("prepare failed for hyphenated call target: {err}"),
            }
        }

        // Enter the hyphenated call target and verify its dialogue executes.
        runtime
            .enter_call(&call_target)
            .expect("enter_call resolves hyphenated module");
        assert_eq!(
            runtime.current_script(),
            Some("hdp://main.hdp/scripts/common/unlock-book-ch01.hks")
        );
        let mut saw_unlock = false;
        let goto_nav = loop {
            match runtime.step().expect("step after call") {
                Some(StoryRuntimeEvent::Effect(StoryEffect::Navigate(req))) => break req,
                Some(StoryRuntimeEvent::Effect(effect)) => {
                    if format!("{effect:?}").contains("Unlocked Chapter 01!") {
                        saw_unlock = true;
                    }
                }
                Some(StoryRuntimeEvent::Wait(_)) => {
                    runtime.resume(hiraku_script::Value::Unit).expect("resume");
                }
                other => assert!(
                    !matches!(other, Some(StoryRuntimeEvent::Completed(_)) | None),
                    "expected story.goto navigation, got {other:?}"
                ),
            }
        };
        assert!(saw_unlock, "expected dialogue from hyphenated call target");

        // 2. Follow `story.goto(@scripts.scn001_end)` -> preload + bytecode bundle lookup + execution!
        assert_eq!(goto_nav.kind, NavigationKind::Goto);
        assert_eq!(goto_nav.path, "scripts/scn001_end.hks");
        let goto_target =
            resolve_navigation_path(&vfs, runtime.current_script(), &goto_nav.path);
        assert_eq!(goto_target, "hdp://main.hdp/scripts/scn001_end.hks");

        let _ = deps
            .prepare(&vfs, &assets, &goto_target)
            .expect("prepare must resolve hyphenated goto target in HDP manifest");
        assert!(
            deps.protects("hdp://main.hdp/bg/scn001-entry.png"),
            "entry image for scripts/scn001-end.hks must be preloaded"
        );
        assert!(
            deps.protects("hdp://main.hdp/bg/scn001-next.png"),
            "lookahead image for scripts/scn001-end.hks must be preloaded"
        );

        let goto_program = compile_story_program(&vfs, &goto_target)
            .expect("bytecode bundle must resolve hyphenated goto target");
        assert!(
            goto_program.for_path(&goto_target).is_some(),
            "StoryProgram::for_path must match hyphenated target via canonical module name"
        );
        let mut goto_runtime = StoryRuntime::new(goto_program).expect("goto runtime starts");
        assert_eq!(
            goto_runtime.entry_path(),
            Some("hdp://main.hdp/scripts/scn001-end.hks")
        );
        let mut saw_end = false;
        for _ in 0..32 {
            match goto_runtime.step().expect("step goto target") {
                Some(StoryRuntimeEvent::Effect(effect)) => {
                    if format!("{effect:?}").contains("Reached scn001-end!") {
                        saw_end = true;
                        break;
                    }
                }
                Some(StoryRuntimeEvent::Completed(_)) => break,
                _ => {}
            }
        }
        assert!(saw_end, "expected dialogue from hyphenated goto target");

        // 3. Verify hyphenated UI component evaluates from bytecode bundle by both module ref and underscore path.
        for ui_ref in ["ui.load_grid::view", "hdp://main.hdp/ui/load_grid.hks"] {
            let screen = evaluate_ui_project_with_args(
                &vfs,
                ui_ref,
                UiContext::default(),
                &TextureCatalog::default(),
                &TermCatalog::default(),
                &[],
            )
            .unwrap_or_else(|err| panic!("UI `{ui_ref}` failed from bytecode bundle: {err}"));
            assert!(
                format!("{screen:?}").contains("Load Grid Ready"),
                "expected precompiled UI node text for `{ui_ref}`"
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bundle_deduplicates_ui_aliases_omits_execution_bytecode_and_rejects_legacy_bhson() {
        let dir = std::env::temp_dir().join(format!(
            "hiraku_bytecode_bundle_dedup_test_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(dir.join("ui")).unwrap();
        fs::write(
            dir.join("lib_a.hks"),
            r#"
struct LocalOnly { x: Int }
global fn make_sum(n: Int) -> Int {
    let v = LocalOnly.{ x: n }
    v.x + 1
}
"#,
        )
        .unwrap();
        fs::write(
            dir.join("startup.hks"),
            r#"
let .{ make_sum } = @lib_a
"Narrator": f"sum={make_sum(41)}"
"#,
        )
        .unwrap();
        fs::write(
            dir.join("ui/panel.hks"),
            r#"
global fn main() -> UiNode {
    box {
        text("Panel Ready").position(0, 0).size(100, 40)
    }
}
"#,
        )
        .unwrap();

        // Compare live linked program fingerprints against serialized + hydrated bundle.
        let sources = collect_project_hks_sources(&dir).unwrap();
        let mut story_models = StoryModelTypes::default();
        let live_story =
            compile_library_project_with_pass(sources, Some(&mut story_models)).unwrap();

        let bundle_bytes =
            compile_project_bytecode_bundle(&dir).expect("compile compact bytecode bundle");
        assert!(
            bundle_bytes.starts_with(wire::MAGIC),
            "compiled bundle must use compact HKBC wire framing"
        );

        let decoded: BytecodeBundle =
            wire::from_slice_with_limits(&bundle_bytes, BUNDLE_WIRE_LIMITS)
                .expect("decode raw BytecodeBundle");
        assert_eq!(decoded.format_version, BUNDLE_FORMAT_VERSION);
        assert_eq!(
            decoded.ui_documents.len(),
            1,
            "single-export UI script must be stored once, not duplicated per alias"
        );
        assert!(
            decoded.ui_keys.contains_key("ui.panel::main")
                && decoded.ui_keys.contains_key("ui/panel.hks"),
            "both component ref and path alias must map to the deduplicated UI document"
        );
        assert_eq!(
            decoded.ui_keys["ui.panel::main"],
            decoded.ui_keys["ui/panel.hks"]
        );
        for module in &decoded.story.modules {
            assert!(
                module.execution_bytecode.is_none(),
                "derived execution_bytecode must be omitted on wire"
            );
            assert!(
                module.bytecode.global_layout.is_none(),
                "per-module global_layout duplicate must be omitted on wire"
            );
        }

        // Hydrate bundle and verify fingerprints & execution symbols match live compilation.
        let loaded = load_bytecode_bundle(&bundle_bytes, "hdp://test.hdp/")
            .expect("hydrate compact bytecode bundle");
        assert_eq!(loaded.story.modules.len(), live_story.program.modules.len());
        for (hydrated, live) in loaded
            .story
            .modules
            .iter()
            .zip(live_story.program.modules.iter())
        {
            assert_eq!(hydrated.fingerprint, live.fingerprint);
            assert_eq!(hydrated.execution_fingerprint, live.execution_fingerprint);
            assert_eq!(hydrated.snapshot_fingerprint(), live.snapshot_fingerprint());
            assert_eq!(
                hydrated.execution_bytecode().symbols,
                live.execution_bytecode().symbols
            );
            assert_eq!(
                hydrated.execution_bytecode().instructions,
                live.execution_bytecode().instructions
            );
            assert_eq!(
                hydrated.execution_bytecode().functions(),
                live.execution_bytecode().functions()
            );
        }

        // Legacy BHSON v1 bundles must produce a clear repack error.
        let legacy_err = match load_bytecode_bundle(b"BHSON\0\x01\x00\x00", "") {
            Ok(_) => panic!("legacy BHSON bundle must be rejected"),
            Err(err) => err,
        };
        assert!(
            legacy_err.contains("legacy BHSON") && legacy_err.contains("repack"),
            "unexpected legacy error: {legacy_err}"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
