use super::*;

pub(super) fn copy_snippet_to_clipboard(
    snippet: &str,
    project: &mut EditorProject,
    clipboard: Option<&mut Clipboard>,
) -> bool {
    let trimmed = snippet.trim();
    if trimmed.is_empty() || trimmed.starts_with("//") {
        project.log_warn("Nothing to copy from preview");
        return false;
    }
    if let Some(cb) = clipboard {
        match cb.set_text(trimmed.to_string()) {
            Ok(()) => {
                project.log_info(format!("Copied HKS snippet: {trimmed}"));
                return true;
            }
            Err(err) => {
                project.log_warn(format!("Failed to copy HKS snippet to clipboard: {err}"));
            }
        }
    } else {
        project.log_warn("Clipboard resource unavailable in this environment");
    }
    false
}

pub(super) fn insert_snippet_into_active_script(snippet: &str, project: &mut EditorProject) {
    let trimmed = snippet.trim();
    if trimmed.is_empty() || trimmed.starts_with("//") {
        project.log_warn("Select a character or texture before inserting into script");
        return;
    }
    let Some(path) = project.active_tab.clone() else {
        project.log_warn("Open a script tab in the Story workspace before inserting a snippet");
        return;
    };
    let sel = project.selected_command;
    let next_source = {
        let Some(doc) = project.documents.get(&path) else {
            return;
        };
        let after = sel.and_then(|i| doc.commands.get(i));
        insert_raw_snippet_after(&doc.source, after, trimmed)
    };
    project.replace_active_source(next_source);
    let next_sel = project.documents.get(&path).and_then(|doc| {
        let idx = sel
            .map(|i| (i + 1).min(doc.commands.len().saturating_sub(1)))
            .unwrap_or_else(|| doc.commands.len().saturating_sub(1));
        (!doc.commands.is_empty()).then_some(idx)
    });
    if next_sel.is_some() {
        project.select_command(next_sel);
    }
    project.log_info(format!("Inserted `{trimmed}` into {path}"));
}

// ---------------------------------------------------------------------------
// HKS Snippet Generation & Cross-Module Actor Discovery
// ---------------------------------------------------------------------------

fn escape_hks_string(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

pub(super) fn find_bound_actor_var_in_project(project: &EditorProject, character_id: &str) -> Option<String> {
    let active_source = project.active_doc().map(|doc| doc.source.as_str());
    let mut docs: Vec<(&str, &str)> = project
        .documents
        .iter()
        .map(|(path, doc)| (path.as_str(), doc.source.as_str()))
        .collect();
    docs.sort_by_key(|(path, _)| *path);
    find_bound_actor_var_in_sources(active_source, docs, character_id)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ParsedModuleBinding {
    Alias {
        alias: String,
        target_suffix: String,
    },
    Destructure {
        names: Vec<String>,
        target_suffix: String,
    },
}

fn normalize_at_binding_suffix(rhs: &str) -> Option<String> {
    let at_rest = rhs.trim().strip_prefix('@')?;
    let cleaned = at_rest
        .split("//")
        .next()
        .unwrap_or(at_rest)
        .trim()
        .trim_end_matches(';');
    let stripped = cleaned
        .strip_prefix("root.")
        .or_else(|| cleaned.strip_prefix("super."))
        .unwrap_or(cleaned);
    (!stripped.is_empty()).then(|| stripped.to_owned())
}

fn parse_module_bindings(source: &str) -> Vec<ParsedModuleBinding> {
    let mut out = Vec::new();
    for line in source.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("let ") else {
            continue;
        };
        let Some((lhs, rhs)) = rest.split_once('=') else {
            continue;
        };
        let Some(target_suffix) = normalize_at_binding_suffix(rhs) else {
            continue;
        };
        let lhs = lhs.trim();
        if let Some(inner) = lhs.strip_prefix(".{").and_then(|s| s.strip_suffix('}')) {
            let names: Vec<String> = inner
                .split(',')
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect();
            if !names.is_empty() {
                out.push(ParsedModuleBinding::Destructure {
                    names,
                    target_suffix,
                });
            }
        } else if !lhs.is_empty()
            && lhs.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            out.push(ParsedModuleBinding::Alias {
                alias: lhs.to_owned(),
                target_suffix,
            });
        }
    }
    out
}

fn module_matches_suffix(path: &str, suffix: &str) -> bool {
    let Ok(canonical) = hiraku_script::project::canonical_module_name(path) else {
        return false;
    };
    canonical == suffix || canonical.ends_with(&format!(".{suffix}"))
}

fn match_char_binding_line(line: &str, character_id: &str, exported_only: bool) -> Option<String> {
    let trimmed = line.trim();
    let rest = trimmed
        .strip_prefix("global let ")
        .or_else(|| trimmed.strip_prefix("global var "))
        .or_else(|| (!exported_only).then(|| trimmed.strip_prefix("let ")).flatten())
        .or_else(|| (!exported_only).then(|| trimmed.strip_prefix("var ")).flatten())?;
    let (lhs, rhs) = rest.split_once('=')?;
    let var_name = lhs.split(':').next().unwrap_or(lhs).trim();
    if var_name.is_empty()
        || !var_name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return None;
    }
    let rhs_trimmed = rhs.trim();
    let call_rest = rhs_trimmed.strip_prefix("char")?.trim_start();
    let args = call_rest.strip_prefix('(')?;
    let expected_lit = format!("\"{}\"", escape_hks_string(character_id));
    if args.trim_start().starts_with(&expected_lit) {
        return Some(var_name.to_string());
    }
    None
}

/// Resolves an actor variable name bound to `char("<character_id>")` across the active script
/// and all loaded project modules.
pub fn find_bound_actor_var_in_sources<'a>(
    active_source: Option<&str>,
    project_sources: impl IntoIterator<Item = (&'a str, &'a str)>,
    character_id: &str,
) -> Option<String> {
    if let Some(src) = active_source
        && let Some(var) = find_bound_actor_var(src, character_id)
    {
        return Some(var);
    }

    let docs: Vec<(&str, &str)> = project_sources.into_iter().collect();

    if let Some(src) = active_source {
        let bindings = parse_module_bindings(src);
        if !bindings.is_empty() {
            for &(path, doc_src) in &docs {
                for binding in &bindings {
                    match binding {
                        ParsedModuleBinding::Destructure {
                            names,
                            target_suffix,
                        } if module_matches_suffix(path, target_suffix) => {
                            for line in doc_src.lines() {
                                if let Some(var) = match_char_binding_line(line, character_id, true)
                                    && names.iter().any(|n| n == &var)
                                {
                                    return Some(var);
                                }
                            }
                        }
                        ParsedModuleBinding::Alias {
                            alias,
                            target_suffix,
                        } if module_matches_suffix(path, target_suffix) => {
                            for line in doc_src.lines() {
                                if let Some(var) = match_char_binding_line(line, character_id, true)
                                {
                                    return Some(format!("{alias}.{var}"));
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    for &(_path, doc_src) in &docs {
        for line in doc_src.lines() {
            if let Some(var) = match_char_binding_line(line, character_id, true) {
                return Some(var);
            }
        }
    }

    None
}

/// Scans `script_source` for a binding like `let hero = char("hero_id")` or
/// `global let hero = char("hero_id")` and returns the bound identifier (`"hero"`).
pub fn find_bound_actor_var(script_source: &str, character_id: &str) -> Option<String> {
    for line in script_source.lines() {
        if let Some(var) = match_char_binding_line(line, character_id, false) {
            return Some(var);
        }
    }
    None
}

/// Generates a full fluent HKS chain with optional `.at(...)`, `.scale(...)`, and `.show()`.
pub fn format_character_hks_chain(
    character_id: &str,
    bound_var: Option<&str>,
    poses: &[String],
    opts: HksChainOptions,
) -> String {
    format_character_hks_chain_with_motion(character_id, bound_var, poses, None, opts)
}

/// Generates a full fluent HKS chain with optional `.motion(...)`, `.at(...)`, `.scale(...)`, and `.show()`.
pub fn format_character_hks_chain_with_motion(
    character_id: &str,
    bound_var: Option<&str>,
    poses: &[String],
    motion: Option<&str>,
    opts: HksChainOptions,
) -> String {
    let mut out = match bound_var {
        Some(var) if !var.is_empty() => var.to_string(),
        _ => format!("char({})", crate::model::command_list::quote_hks_string(character_id)),
    };
    for pose in poses {
        out.push_str(&format!(".pose({})", crate::model::command_list::quote_hks_string(pose)));
    }
    if let Some(m) = motion.filter(|m| !m.trim().is_empty()) {
        out.push_str(&format!(".motion({})", crate::model::command_list::quote_hks_string(m)));
    }
    if let Some(slot) = opts.placement.hks_arg() {
        out.push_str(&format!(".at({slot})"));
    }
    if let Some(scale) = opts.scale.hks_value() {
        out.push_str(&format!(".scale({scale})"));
    }
    if opts.include_show
        || (poses.is_empty()
            && motion.is_none()
            && opts.placement == HksPlacementPreset::None
            && opts.scale == HksScalePreset::None)
    {
        out.push_str(".show()");
    }
    out
}

/// Generates a clean HKS statement for showing a texture/background/CG asset.
pub fn format_texture_hks_snippet(texture_id: &str) -> String {
    let quoted = crate::model::command_list::quote_hks_string(texture_id);
    if texture_id.starts_with("cg/") {
        format!("cg({quoted})")
    } else {
        format!("bg({quoted})")
    }
}

/// Inserts a raw HKS statement line immediately after `after_item` (preserving indentation),
/// or appends cleanly to the end of `source`.
pub fn insert_raw_snippet_after(
    source: &str,
    after_item: Option<&CommandItem>,
    snippet: &str,
) -> String {
    let Some(item) = after_item else {
        let mut out = source.to_string();
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(snippet);
        out.push('\n');
        return out;
    };

    let line_end = source[item.span.end..]
        .find('\n')
        .map(|i| item.span.end + i + 1)
        .unwrap_or(source.len());
    let indent_str = "    ".repeat(item.indent);
    let indented = snippet
        .lines()
        .map(|l| format!("{indent_str}{l}"))
        .collect::<Vec<_>>()
        .join("\n");

    let mut out = String::with_capacity(source.len() + indented.len() + 2);
    out.push_str(&source[..line_end]);
    if line_end == source.len() && !source.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&indented);
    out.push('\n');
    out.push_str(&source[line_end..]);
    out
}

pub(super) fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let taken: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{taken}…")
    } else {
        taken
    }
}
