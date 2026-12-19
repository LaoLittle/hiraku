//! Precompiled bytecode bundle for HDP archives (`.hiraku/bytecode.bhson`).
//!
//! Packs the project's linked story program and precompiled UI documents into a
//! single BHSON payload so runtime startup and scene transitions require zero
//! `.hks` source files or on-device compilation.

use crate::script::{
    capabilities::story_manifest,
    project::{StoryProgram, compile_library_project_with_pass},
    ui::UiContext,
    ui_vm::{
        StoryModelTypes, base_ui_manifest_hash, compile_project_ui_documents,
        ui_manifest_for_bundle,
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

const BUNDLE_FORMAT_VERSION: u32 = 1;

const BUNDLE_BHSON_LIMITS: hiraku_script::bhson::Limits = hiraku_script::bhson::Limits {
    max_bytes: 256 * 1024 * 1024,
    max_values: 16 * 1024 * 1024,
    max_depth: 512,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct SerializedUiBundleEntry {
    pub entry_path: String,
    pub namespaces: Vec<String>,
    pub document: SerializedUiDocument,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct BytecodeBundle {
    pub format_version: u32,
    pub bytecode_version: u16,
    pub story_manifest_hash: u64,
    pub ui_base_manifest_hash: u64,
    pub story: SerializedLinkedProgram,
    pub story_paths: BTreeMap<String, ModuleId>,
    pub ui_documents: BTreeMap<String, SerializedUiBundleEntry>,
}

pub(crate) struct LoadedUiBundleEntry {
    pub entry_path: String,
    pub namespaces: BTreeSet<Arc<str>>,
    pub document: SerializedUiDocument,
}

pub(crate) struct LoadedBytecodeBundle {
    pub story: LinkedProgram,
    pub story_paths: BTreeMap<String, ModuleId>,
    pub ui_documents: BTreeMap<String, LoadedUiBundleEntry>,
}

impl LoadedBytecodeBundle {
    pub(crate) fn story_entry(&self, entry: &str) -> Result<StoryProgram, String> {
        let Some(&module_id) = self.story_paths.get(entry) else {
            return Err(format!(
                "precompiled bytecode bundle does not contain story script `{entry}`"
            ));
        };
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
        let Some(entry) = self.ui_documents.get(component_ref) else {
            return Err(format!(
                "precompiled bytecode bundle does not contain UI component `{component_ref}`"
            ));
        };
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
    let sources = collect_project_hks_sources(root)?;
    let mut story_models = StoryModelTypes::default();
    let compiled_story = compile_library_project_with_pass(sources.clone(), Some(&mut story_models))
        .map_err(|errors| render_project_errors(&sources, errors))?;

    let story_paths: BTreeMap<String, ModuleId> = compiled_story
        .paths
        .iter()
        .filter(|(path, _)| !path.starts_with("embedded://"))
        .map(|(path, &id)| (path.clone(), id))
        .collect();

    let ui_documents = compile_project_ui_documents(&sources, story_models)?;

    let bundle = BytecodeBundle {
        format_version: BUNDLE_FORMAT_VERSION,
        bytecode_version: BYTECODE_VERSION,
        story_manifest_hash: story_manifest().hash(),
        ui_base_manifest_hash: base_ui_manifest_hash(),
        story: compiled_story.program.to_serializable(true),
        story_paths,
        ui_documents,
    };

    hiraku_script::bhson::to_vec_with_limits(&bundle, BUNDLE_BHSON_LIMITS)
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

pub(crate) fn load_bytecode_bundle(
    bytes: &[u8],
    root: &str,
) -> Result<LoadedBytecodeBundle, String> {
    let mut bundle: BytecodeBundle =
        hiraku_script::bhson::from_slice_with_limits(bytes, BUNDLE_BHSON_LIMITS)
            .map_err(|err| format!("failed to decode precompiled bytecode bundle: {err}"))?;

    if bundle.format_version != BUNDLE_FORMAT_VERSION {
        return Err(format!(
            "unsupported bytecode bundle format v{} (runtime expects v{BUNDLE_FORMAT_VERSION})",
            bundle.format_version
        ));
    }
    if bundle.bytecode_version != BYTECODE_VERSION {
        return Err(format!(
            "precompiled bytecode version v{} is incompatible with runtime v{BYTECODE_VERSION}; repack the HDP archive",
            bundle.bytecode_version
        ));
    }
    let expected_story_hash = story_manifest().hash();
    if bundle.story_manifest_hash != expected_story_hash {
        return Err(
            "precompiled story bytecode was built for a different engine API version; repack the HDP archive"
                .to_string(),
        );
    }
    let expected_ui_hash = base_ui_manifest_hash();
    if bundle.ui_base_manifest_hash != expected_ui_hash {
        return Err(
            "precompiled UI bytecode was built for a different engine API version; repack the HDP archive"
                .to_string(),
        );
    }

    prepend_root_to_program(root, &mut bundle.story);
    let story = LinkedProgram::from_serializable(bundle.story, Arc::new(story_manifest()))?;

    let mut story_paths = BTreeMap::new();
    for (rel, id) in bundle.story_paths {
        story_paths.insert(format!("{root}{rel}"), id);
        if !root.is_empty() {
            story_paths.insert(rel, id);
        }
    }

    let mut ui_documents = BTreeMap::new();
    for (key, mut entry) in bundle.ui_documents {
        prepend_root_to_program(root, &mut entry.document.program);
        let full_entry_path = if root.is_empty() || entry.entry_path.starts_with(root) {
            entry.entry_path.clone()
        } else {
            format!("{root}{}", entry.entry_path)
        };
        let loaded = LoadedUiBundleEntry {
            entry_path: full_entry_path,
            namespaces: entry.namespaces.into_iter().map(Arc::<str>::from).collect(),
            document: entry.document,
        };
        // Component refs (`mod::fn`) stay root-independent; file-path keys are
        // also indexed with `root` prefix so both `ui/foo.hks` and `hdp://pkg/ui/foo.hks` resolve.
        if !root.is_empty() && hiraku_ui::parse_component_ref(&key).is_none() {
            ui_documents.insert(
                format!("{root}{key}"),
                LoadedUiBundleEntry {
                    entry_path: loaded.entry_path.clone(),
                    namespaces: loaded.namespaces.clone(),
                    document: loaded.document.clone(),
                },
            );
        }
        ui_documents.insert(key, loaded);
    }

    Ok(LoadedBytecodeBundle {
        story,
        story_paths,
        ui_documents,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        glossary::TermCatalog,
        script::{
            project::compile_story_program,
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
    canvas {
        text("HUD Ready").at(.abs(10, 10)).size(.abs(200, 40))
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
}
