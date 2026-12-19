use crate::model::{CommandFields, EditorProject};

/// Scans project scripts for `profile.read<T>("key")` and `profile.write("key", ...)` keys
/// so the Condition Rule Builder can suggest existing profile flags directly.
pub(super) fn collect_project_profile_keys(project: &EditorProject) -> Vec<(String, String)> {
    let mut keys: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    for (path, doc) in &project.documents {
        if project.is_ui_script(path) {
            continue;
        }
        let src = doc.source.as_str();
        let mut cursor = 0usize;
        while let Some(rel) = src[cursor..].find("profile.") {
            let start = cursor + rel + "profile.".len();
            let rest = &src[start..];
            if let Some(after_read) = rest.strip_prefix("read") {
                let mut ty = "Bool".to_string();
                let mut inner = after_read.trim_start();
                if let Some(after_lt) = inner.strip_prefix('<')
                    && let Some(gt) = after_lt.find('>')
                {
                    let parsed_ty = after_lt[..gt].trim();
                    if matches!(parsed_ty, "Bool" | "Int" | "Float" | "String") {
                        ty = parsed_ty.to_string();
                    }
                    inner = after_lt[gt + 1..].trim_start();
                }
                if let Some(after_lp) = inner.strip_prefix('(') {
                    let after_lp = after_lp.trim_start();
                    if let Some(after_q) = after_lp.strip_prefix('"')
                        && let Some(end_q) = after_q.find('"')
                    {
                        let key = after_q[..end_q].trim();
                        if !key.is_empty() {
                            keys.entry(key.to_string()).or_insert(ty);
                        }
                    }
                }
            } else if let Some(after_write) = rest.strip_prefix("write") {
                let inner = after_write.trim_start();
                if let Some(after_lp) = inner.strip_prefix('(') {
                    let after_lp = after_lp.trim_start();
                    if let Some(after_q) = after_lp.strip_prefix('"')
                        && let Some(end_q) = after_q.find('"')
                    {
                        let key = after_q[..end_q].trim();
                        let val_rest = after_q[end_q + 1..]
                            .trim_start()
                            .strip_prefix(',')
                            .map(str::trim_start)
                            .unwrap_or("");
                        let ty = if val_rest.starts_with('"') {
                            "String"
                        } else if val_rest.starts_with("true") || val_rest.starts_with("false") {
                            "Bool"
                        } else if val_rest
                            .chars()
                            .next()
                            .is_some_and(|c| c.is_ascii_digit() || c == '-')
                        {
                            if val_rest
                                .chars()
                                .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-')
                                .any(|c| c == '.')
                            {
                                "Float"
                            } else {
                                "Int"
                            }
                        } else {
                            "Bool"
                        };
                        if !key.is_empty() {
                            keys.entry(key.to_string())
                                .or_insert_with(|| ty.to_string());
                        }
                    }
                }
            }
            cursor = start;
        }
    }
    keys.into_iter().collect()
}

pub(super) fn collect_script_variables(project: &EditorProject) -> Vec<(String, String)> {
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    let mut module_aliases: Vec<(String, String)> = Vec::new();
    if let Some(doc) = project.active_doc() {
        for item in &doc.commands {
            match &item.fields {
                CommandFields::Variable {
                    global,
                    name,
                    mutable,
                    expr,
                    ..
                } if !name.trim().is_empty() => {
                    let n = name.trim().to_string();
                    let trimmed_expr = expr.trim();
                    if trimmed_expr.starts_with('@') {
                        module_aliases.push((n.clone(), trimmed_expr.to_string()));
                    } else if seen.insert(n.clone()) {
                        let detail = match (*global, *mutable) {
                            (true, true) => "global var",
                            (true, false) => "global let",
                            (false, true) => "local var",
                            (false, false) => "local let",
                        };
                        out.push((n, detail.into()));
                    }
                }
                CommandFields::Assign { target, .. } if !target.trim().is_empty() => {
                    let n = target.trim().to_string();
                    if seen.insert(n.clone()) {
                        out.push((n, "assigned".into()));
                    }
                }
                _ => {}
            }
        }
    }
    let active_script = project.active_tab.as_deref().unwrap_or("startup.hks");
    for (path, doc) in &project.documents {
        if project.is_ui_script(path) {
            continue;
        }
        let Ok(prog) = hiraku_script::parse_program(&doc.source) else {
            continue;
        };
        let mod_ref = EditorProject::format_relative_script_target(active_script, path);
        let root_ref = format!("@root.{}", path.trim_end_matches(".hks").replace('/', "."));
        let matching_aliases: Vec<&str> = module_aliases
            .iter()
            .filter(|(_, target)| target == &mod_ref || target == &root_ref)
            .map(|(alias, _)| alias.as_str())
            .collect();
        for stmt in &prog.statements {
            if let hiraku_script::ast::Stmt::Global { name, mutable, .. } = stmt {
                let kind_lbl = if *mutable { "global var" } else { "global let" };
                for alias in &matching_aliases {
                    let qualified = format!("{alias}.{name}");
                    if seen.insert(qualified.clone()) {
                        out.push((qualified, format!("{kind_lbl} ({path})")));
                    }
                }
                if path == active_script && seen.insert(name.clone()) {
                    out.push((name.clone(), format!("{kind_lbl} ({path})")));
                } else if matching_aliases.is_empty() {
                    let direct = format!("{mod_ref}.{name}");
                    if seen.insert(direct.clone()) {
                        out.push((direct, format!("{kind_lbl} ({path})")));
                    }
                }
            }
        }
    }
    out
}
