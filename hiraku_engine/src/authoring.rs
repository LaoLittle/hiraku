//! Read-only script API descriptions for editor and language-service integrations.
//!
//! These descriptions come from the same native registries and embedded HKS
//! modules used by the runtime. They do not instantiate a VM, grant capabilities,
//! or execute project source.

use hiraku_script::{BuiltinManifest, ScriptSource};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptDomain {
    Story,
    Ui,
}

impl ScriptDomain {
    /// Public native capabilities granted by the host to authored code in this
    /// domain. Privileged library capabilities are deliberately excluded.
    pub fn allows_capability(self, capability: &str) -> bool {
        self.capabilities().contains(&capability)
    }

    pub(crate) fn capabilities(self) -> &'static [&'static str] {
        match self {
            Self::Story => &["storage.story.blocking", "storage.read"],
            Self::Ui => &["storage.ui.queued", "storage.read"],
        }
    }
}

pub fn script_domain(path: &str) -> Option<ScriptDomain> {
    path.ends_with(".hks").then(|| {
        if hiraku_ui::is_ui_source_path(path) {
            ScriptDomain::Ui
        } else {
            ScriptDomain::Story
        }
    })
}

pub fn check_story_sources(sources: Vec<ScriptSource>) -> Vec<hiraku_script::Diagnostic> {
    check_story_sources_impl(sources, None)
}

/// Runs a trusted tooling pass with the same standard library and capability
/// policy as normal story compilation. Observations are valid only when this
/// check returns no error diagnostics; the pass never executes script code.
pub fn check_story_sources_with_hir_pass(
    sources: Vec<ScriptSource>,
    pass: &mut dyn hiraku_script::hir::HirPass,
) -> Vec<hiraku_script::Diagnostic> {
    check_story_sources_impl(sources, Some(pass))
}

fn check_story_sources_impl(
    sources: Vec<ScriptSource>,
    pass: Option<&mut dyn hiraku_script::hir::HirPass>,
) -> Vec<hiraku_script::Diagnostic> {
    let mut diagnostics = Vec::new();
    for source in &sources {
        if let Ok(program) = hiraku_script::parse_program(&source.source) {
            diagnostics.extend(
                program
                    .warnings
                    .iter()
                    .map(|warning| warning.diagnostic(hiraku_script::SourceId::new(&source.path))),
            );
        }
    }
    if let Err(errors) = crate::script::story::compile_library_project_with_pass(sources, pass) {
        diagnostics.extend(errors.into_iter().map(|error| {
            let source = hiraku_script::SourceId::new(error.path);
            let mut diagnostic = error.error.diagnostic(source.clone());
            if diagnostic.labels.is_empty() {
                diagnostic
                    .labels
                    .push(hiraku_script::DiagnosticLabel::primary(source, 0..0));
            }
            diagnostic
        }));
    }
    diagnostics
}

pub fn check_ui_source(path: &str, source: &str) -> Vec<hiraku_script::Diagnostic> {
    let mut diagnostics = Vec::new();
    match hiraku_script::parse_program(source) {
        Ok(program) => diagnostics.extend(program.warnings.iter()
            .map(|warning| warning.diagnostic(hiraku_script::SourceId::new(path)))),
        Err(errors) => return errors.into_iter()
            .map(|error| error.diagnostic(hiraku_script::SourceId::new(path))).collect(),
    }
    diagnostics.extend(crate::script::ui::check_ui_source(path, source));
    diagnostics
}

/// Check each UI entry independently against one shared project library catalog.
/// Story model inference and neutral-library classification run once.
pub fn check_ui_sources(sources: Vec<ScriptSource>) -> Vec<hiraku_script::Diagnostic> {
    crate::script::ui::check_ui_project_sources(sources)
}

/// Native signatures and standard-library declarations for one script domain.
///
/// Completion clients must omit the reserved `intrinsics` namespace and native
/// functions whose required capability is not allowed by the selected
/// [`ScriptDomain`]. Public domain capabilities do not expose privileged natives.
/// Script sources retain their namespace so imported names resolve consistently
/// with actual compilation. Project globals and imports must be added separately.
pub struct ScriptApi {
    pub manifest: BuiltinManifest,
    pub sources: Vec<ScriptSource>,
}

/// Describe story (`false`) or declarative UI (`true`) scripting without loading
/// game assets. Reuse this result; native registration need not run per keystroke.
pub fn script_api(ui: bool) -> ScriptApi {
    if ui {
        let (manifest, source) = crate::script::ui::authoring_api();
        ScriptApi {
            manifest,
            sources: vec![source, crate::script::story::profile_source(ScriptDomain::Ui)],
        }
    } else {
        ScriptApi {
            manifest: crate::script::capabilities::story_manifest(),
            sources: vec![
                crate::script::story::dialogue_source(),
                crate::script::story::profile_source(ScriptDomain::Story),
            ],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn structured_project_errors_keep_cross_module_types_and_source_ranges() {
        let errors = check_story_sources(vec![
            ScriptSource {
                path: "common.hks".into(),
                namespace: None,
                source: "global fn alice() -> Int { 7 }".into(),
            },
            ScriptSource {
                path: "main.hks".into(),
                namespace: None,
                source: "let name: String = alice()".into(),
            },
        ]);
        assert!(!errors.is_empty());
        assert!(errors.iter().any(|error| {
            error.labels.iter().any(|label| {
                label.source.as_str() == "main.hks" && label.span.end > label.span.start
            })
        }));
        assert!(errors.iter().any(|error| error.message.contains("String")));
        assert!(errors.iter().all(|error| !error.message.contains('\u{1b}')));
    }
    #[test]
    fn authoring_hir_observation_preserves_the_intrinsic_capability_policy() {
        #[derive(Default)]
        struct Observer(usize);
        impl hiraku_script::hir::HirPass for Observer {
            fn run<'hir>(
                &mut self,
                _: &'hir hiraku_script::HirArena,
                _: &mut hiraku_script::HirProgram<'hir>,
                _: &BuiltinManifest,
            ) -> Result<(), Vec<hiraku_script::CompileError>> {
                self.0 += 1;
                Ok(())
            }
        }
        let source = |text: &str| {
            vec![ScriptSource {
                path: "alice.hks".into(),
                namespace: None,
                source: text.into(),
            }]
        };
        let mut observer = Observer::default();
        assert!(
            check_story_sources_with_hir_pass(
                source("let alice = char(\"alice\"); alice.focus(false)"),
                &mut observer
            )
            .is_empty()
        );
        assert!(observer.0 > 0);
        assert!(
            !check_story_sources_with_hir_pass(
                source("intrinsics.engine.narrate(\"Hello\")"),
                &mut observer
            )
            .is_empty()
        );
        for operation in ["submitActor", "awaitActor"] {
            let errors = check_story_sources_with_hir_pass(
                source(&format!("intrinsics.engine.{operation}(.{{}})")),
                &mut observer,
            );
            assert!(errors.iter().any(|error| error.severity == hiraku_script::Severity::Error), "{errors:?}");
        }
    }
    #[test]
    fn script_domains_match_runtime_project_routing() {
        for path in [
            "ui/alice.hks",
            "screens/alice.ui.hks",
            "hdp://main.hdp/ui/alice.hks",
        ] {
            assert_eq!(script_domain(path), Some(ScriptDomain::Ui));
        }
        assert_eq!(
            script_domain("scripts/alice.hks"),
            Some(ScriptDomain::Story)
        );
        assert_eq!(script_domain("alice.char.hson"), None);
    }

    #[test]
    fn persistent_objects_have_the_same_typed_api_in_both_domains() {
        for ui in [false, true] {
            let mut api = script_api(ui);
            let domain = if ui { ScriptDomain::Ui } else { ScriptDomain::Story };
            assert!(api.sources.iter().all(|source| script_domain(&source.path) == Some(domain)));
            api.sources.push(ScriptSource {
                path: "main.hks".into(),
                namespace: None,
                source: r#"
                    import profile
                    struct Alice { name: String, score: Int }
                    let fallback = Alice.{ name: "alice", score: 0 }
                    let loaded: Alice = profile.read("alice", fallback)
                    profile.write("alice", loaded)
                "#
                .into(),
            });
            if ui {
                hiraku_ui::UiDocument::compile_checked("main.hks", api.sources.clone(), &api.manifest)
                    .expect("UI-domain profile queries pass document neutrality checks");
            }
            let mut policy = hiraku_script::ProjectLinkPolicy::default();
            if !ui {
                let path = &api.sources[0].path;
                policy.grant(path, "scene.actor");
                policy.grant(path, "dialogue.write");
            }
            hiraku_script::compile_project_with_policy(api.sources, &api.manifest, &policy)
                .expect("persistent API compiles and links for both story and UI");
        }
    }

    #[test]
    fn ui_description_exposes_widgets_and_read_only_model_types() {
        let api = script_api(true);
        assert!(api.manifest.globals().contains_key("dialogue"));
        assert!(api.manifest.globals().contains_key("time"));
        assert!(api.manifest.resolve("button").is_some());
        let module = &api.sources[0];
        assert_eq!(module.namespace.as_deref(), Some("ui.widgets"));
        hiraku_script::parse_program(&module.source).expect("embedded UI library");
    }
}
