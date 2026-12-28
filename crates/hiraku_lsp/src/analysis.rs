//! Typed, transport-independent document analysis shared by LSP and the editor.
//! No disk IO or engine knowledge: unsaved source is always authoritative.
use hiraku_script::{
    cst::SyntaxTree,
    format::{FormatOptions, format_tree},
    span::Span,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Clone, Debug)]
pub struct Diagnostic {
    pub span: Span,
    pub severity: Severity,
    pub code: &'static str,
    pub message: String,
}

pub fn diagnostics(tree: &SyntaxTree) -> Vec<Diagnostic> {
    document_diagnostics(tree, "", None, std::iter::empty())
}

pub(crate) fn document_diagnostics<'a>(
    tree: &'a SyntaxTree,
    path: &'a str,
    namespace: Option<&'a str>,
    modules: impl Iterator<Item = (&'a str, Option<&'a str>, &'a str)> + Clone,
) -> Vec<Diagnostic> {
    let mut result: Vec<_> = tree
        .errors
        .iter()
        .map(|error| Diagnostic {
            span: error.span,
            severity: Severity::Error,
            code: "HKS-PARSE",
            message: error.message.clone(),
        })
        .collect();
    if let Some(ast) = &tree.ast {
        result.extend(ast.warnings.iter().map(|warning| Diagnostic {
            span: warning.span,
            severity: Severity::Warning,
            code: "HKS-SYNTAX",
            message: warning.message.clone(),
        }));
        result.extend(
            hiraku_script::attributes::validate_program_declarations(ast)
                .into_iter()
                .map(|err| Diagnostic {
                    span: err.span,
                    severity: Severity::Error,
                    code: "HKS-DECL",
                    message: err.message,
                }),
        );
        let modules = modules.filter(|(other, _, _)| *other != path);
        let project_warnings = if tree.tokens.iter().any(|token| {
            token.kind == hiraku_script::lex::TokenKind::At
                && !tree.source[token.span.end..].starts_with(':')
        }) && modules
            .clone()
            .any(|(_, _, source)| source.contains("@:mustUse"))
        {
            imported_warnings(tree, path, namespace, modules)
        } else {
            None
        };
        // Keep local diagnostics available while another module is incomplete.
        let warnings = project_warnings.or_else(|| {
            if !tree.source.contains("@:mustUse") {
                return None;
            }
            let arena = hiraku_script::HirArena::new();
            hiraku_script::lower_to_hir(&arena, ast, None)
                .ok()
                .map(|hir| hir.warnings)
        });
        result.extend(warnings.into_iter().flatten().map(|warning| Diagnostic {
            span: warning.span.unwrap_or(Span::new(0, 0)),
            severity: Severity::Warning,
            code: "HKS-MUST-USE",
            message: warning.message,
        }));
    }
    result
}

fn imported_warnings<'a>(
    tree: &'a SyntaxTree,
    path: &'a str,
    namespace: Option<&'a str>,
    modules: impl Iterator<Item = (&'a str, Option<&'a str>, &'a str)>,
) -> Option<Vec<hiraku_script::CompileWarning>> {
    use hiraku_script::{BuiltinId, BuiltinManifest, CompileWarningCollector, ScriptSource};
    // Sibling file URIs share a module root even without an indexed workspace.
    let root = path
        .strip_prefix("file://")
        .and_then(|_| path.rsplit_once('/').map(|(dir, _)| dir));
    let sources = modules
        .chain(std::iter::once((path, namespace, tree.source.as_ref())))
        .map(|(path, namespace, source)| ScriptSource {
            path: path.into(),
            namespace: namespace.map(str::to_owned).or_else(|| {
                let relative = path.strip_prefix(root?)?.strip_prefix('/')?;
                hiraku_script::project::canonical_module_name(relative).ok()
            }),
            source: source.into(),
        })
        .collect();
    let mut collector = CompileWarningCollector::default();
    let manifest = BuiltinManifest::new(Vec::<(String, BuiltinId)>::new());
    hiraku_script::project::compile_project_with_hir_pass(sources, &manifest, &mut collector)
        .ok()?;
    collector.modules.remove(path)
}

/// Parse once and optionally format on a worker, returning only UI-facing data.
pub struct Analysis {
    pub diagnostics: Vec<Diagnostic>,
    /// None when not requested or when syntax is invalid. Never a partial edit.
    pub formatted: Option<String>,
}

pub fn analyze(source: &str, formatting: Option<FormatOptions>) -> Analysis {
    let tree = SyntaxTree::parse(source);
    Analysis {
        diagnostics: diagnostics(&tree),
        formatted: formatting.and_then(|options| format_tree(&tree, options).ok()),
    }
}

pub fn analyze_hson(source: &str, formatting: Option<FormatOptions>) -> Analysis {
    let value = match hiraku_script::hson::parse(source) {
        Ok(value) => value,
        Err(error) => {
            return Analysis {
                diagnostics: error
                    .diagnostics(hiraku_script::SourceId::new("<hson>"))
                    .into_iter()
                    .map(|diagnostic| {
                        let span = diagnostic
                            .labels
                            .first()
                            .map(|label| Span::new_with_end(label.span.start, label.span.end))
                            .unwrap_or(Span::new_with_end(0, 0));
                        Diagnostic {
                            span,
                            severity: Severity::Error,
                            code: "HSON",
                            message: diagnostic.message,
                        }
                    })
                    .collect(),
                formatted: None,
            };
        }
    };
    let formatted = formatting.and_then(|options| {
        let tree = SyntaxTree::parse_literal(source);
        let output = format_tree(&tree, options).ok()?;
        (hiraku_script::hson::parse(&output).ok()? == value).then_some(output)
    });
    Analysis {
        diagnostics: vec![],
        formatted,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hson_format_preserves_comments_and_inert_templates() {
        let source =
            "// Alice\r\n.{name: \"${alice}\", parts: [\"body\", \"head\"], offset: (1, 2)}\r\n";
        let result = analyze_hson(source, Some(FormatOptions::default()));
        assert!(result.diagnostics.is_empty());
        let formatted = result.formatted.expect("valid HSON should format");
        assert!(formatted.contains("// Alice\r\n"));
        assert!(formatted.contains("\"${alice}\""));
        assert_eq!(
            hiraku_script::hson::parse(source).unwrap(),
            hiraku_script::hson::parse(&formatted).unwrap()
        );
        assert_eq!(
            analyze_hson(&formatted, Some(FormatOptions::default()))
                .formatted
                .as_deref(),
            Some(formatted.as_str())
        );
    }

    #[test]
    fn hson_rejects_executable_data_without_partial_formatting() {
        for source in [
            ".{name: char(\"alice\")}",
            ".{name: alice}",
            ".{name: \"Alice\", value: }",
        ] {
            let result = analyze_hson(source, Some(FormatOptions::default()));
            assert!(!result.diagnostics.is_empty(), "{source}");
            assert!(result.formatted.is_none());
            for diagnostic in result.diagnostics {
                assert!(source.is_char_boundary(diagnostic.span.start));
                assert!(source.is_char_boundary(diagnostic.span.end));
            }
        }
    }
    #[test]
    fn invalid_draft_has_diagnostics_but_never_a_partial_format() {
        let result = analyze("let alice =", Some(FormatOptions::default()));
        assert!(!result.diagnostics.is_empty());
        assert!(result.formatted.is_none());
    }
    #[test]
    fn typed_service_and_cst_agree() {
        let source = "fn hello() {\n\"Alice\"\n}";
        let result = analyze(source, Some(FormatOptions::default()));
        assert!(result.diagnostics.is_empty());
        assert_eq!(
            result.formatted.as_deref(),
            Some("fn hello() {\n    \"Alice\"\n}\n")
        );
    }

    #[test]
    fn reports_attribute_and_parameter_default_declaration_diagnostics() {
        let bad = "@:unknownAttr\nfn demo(@:range(10.0, 0.0) a: Float = 1.0, b: Int) -> Float { a }";
        let result = analyze(bad, None);
        let messages: Vec<&str> = result
            .diagnostics
            .iter()
            .filter(|d| d.code == "HKS-DECL")
            .map(|d| d.message.as_str())
            .collect();
        assert!(
            messages.iter().any(|m| m.contains("unknown attribute `@:unknownAttr`")),
            "{messages:?}"
        );
        assert!(
            messages.iter().any(|m| m.contains("minimum bound must be <= maximum bound")),
            "{messages:?}"
        );
        assert!(
            messages.iter().any(|m| m.contains("non-default parameter `b`")),
            "{messages:?}"
        );
    }
}
