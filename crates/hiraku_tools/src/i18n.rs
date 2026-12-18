//! Translation workflow over the engine's typed list of translatable texts.
//!
//! * `export` syncs `localization.csv` using the existing catalog as base:
//!   - matched ids keep all existing target-language translations and update
//!     `original` to the current clean source (with `#id[...]` stripped);
//!   - new ids are appended with empty target-language columns;
//!   - unmatched old rows (deleted lines or modified unpinned lines) are
//!     preserved verbatim so translations are never lost.
//! * `refresh` records that translations were reviewed against the current
//!   script text (`original` column).
//! * `check` reports what a release would show untranslated or wrongly.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use hiraku_text::catalog::{Catalog, CatalogRow};

/// One translatable literal found by the compiler.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptText {
    /// Project-relative script path with `/` separators.
    pub path: String,
    /// Byte offset of the string literal's opening quote.
    pub start: usize,
    pub id: Option<String>,
    pub source: String,
    pub env_paths: Vec<String>,
}

/// Syncs `localization.csv` against `texts` using `previous` as base.
///
/// Columns match every declared language except the scripts' own.
pub fn export(previous: Option<Catalog>, texts: &[ScriptText], languages: &[String]) -> Result<Catalog, String> {
    let mut catalog = previous.unwrap_or_default();
    if let Some(undeclared) = catalog.languages.iter().find(|language| !languages.contains(language)) {
        return Err(format!("localization.csv column `{undeclared}` is not a declared translation language"));
    }
    for language in languages {
        if catalog.column(language).is_none() {
            catalog.languages.push(language.clone());
            for row in &mut catalog.rows {
                row.translations.push(String::new());
            }
        }
    }
    let mut extracted: Vec<(&str, &str)> = Vec::new();
    let mut extracted_sources: HashMap<&str, (&str, &str)> = HashMap::new();
    for text in texts {
        let Some(id) = text.id.as_deref() else { continue };
        if let Some(&(first_path, first_source)) = extracted_sources.get(id) {
            if first_source != text.source {
                return Err(format!(
                    "text id `{id}` marks different text in `{first_path}` ({first_source:?}) and `{}` ({:?})",
                    text.path, text.source
                ));
            }
        } else {
            extracted_sources.insert(id, (text.path.as_str(), text.source.as_str()));
            extracted.push((id, text.source.as_str()));
        }
    }

    let mut base_index: HashMap<String, usize> = catalog
        .rows
        .iter()
        .enumerate()
        .map(|(index, row)| (row.id.clone(), index))
        .collect();
    for (id, clean_source) in extracted {
        if let Some(&index) = base_index.get(id) {
            // Preserve all existing target-language translations and update `original`
            // to the current clean source text.
            catalog.rows[index].original = clean_source.to_owned();
        } else {
            base_index.insert(id.to_owned(), catalog.rows.len());
            catalog.rows.push(CatalogRow {
                id: id.to_owned(),
                original: clean_source.to_owned(),
                translations: vec![String::new(); catalog.languages.len()],
                line: 0,
            });
        }
    }
    // Rows present in `base` but not matched by `extracted` are preserved verbatim.
    Ok(catalog)
}

/// Marks rows as reviewed against the current script text. `ids` limits the
/// refresh; `None` refreshes every stale row.
pub fn refresh(catalog: &mut Catalog, texts: &[ScriptText], ids: Option<&HashSet<String>>) -> usize {
    let sources: HashMap<&str, &str> = texts.iter().filter_map(|text| Some((text.id.as_deref()?, text.source.as_str()))).collect();
    let mut changed = 0;
    for row in &mut catalog.rows {
        if ids.is_some_and(|ids| !ids.contains(&row.id)) {
            continue;
        }
        if let Some(source) = sources.get(row.id.as_str()) && row.original != *source {
            row.original = (*source).to_owned();
            changed += 1;
        }
    }
    changed
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Issue {
    pub severity: Severity,
    pub message: String,
}

pub fn check(catalog: Option<&Catalog>, texts: &[ScriptText], languages: &[String]) -> Vec<Issue> {
    let mut issues = Vec::new();
    let error = |message: String| Issue { severity: Severity::Error, message };
    let warning = |message: String| Issue { severity: Severity::Warning, message };
    let mut ids: BTreeMap<&str, &ScriptText> = BTreeMap::new();
    for text in texts {
        match &text.id {
            None => issues.push(error(format!("{}: text at byte {} has no text id", text.path, text.start))),
            Some(id) => if let Some(first) = ids.get(id.as_str()) {
                // One text may be marked wherever it appears (a speaker name).
                if first.source != text.source {
                    issues.push(error(format!("text id `{id}` marks different text in {} and {}", first.path, text.path)));
                }
            } else {
                ids.insert(id.as_str(), text);
            },
        }
    }
    let Some(catalog) = catalog else {
        if !languages.is_empty() && !ids.is_empty() {
            issues.push(error("localization.csv is missing; run `hiraku-cli i18n export`".into()));
        }
        return issues;
    };
    for language in &catalog.languages {
        if !languages.contains(language) {
            issues.push(error(format!("localization.csv column `{language}` is not a declared translation language")));
        }
    }
    let mut untranslated: BTreeMap<&str, usize> = BTreeMap::new();
    let rows: HashSet<&str> = catalog.rows.iter().map(|row| row.id.as_str()).collect();
    for id in ids.keys().filter(|id| !rows.contains(**id)) {
        issues.push(error(format!("text id `{id}` has no localization.csv row; run `hiraku-cli i18n export`")));
    }
    for row in &catalog.rows {
        let Some(text) = ids.get(row.id.as_str()) else {
            issues.push(warning(format!("line {}: `{}` is no longer used by any script", row.line, row.id)));
            continue;
        };
        if row.original != text.source {
            issues.push(warning(format!("line {}: `{}` changed since translation; review, then `hiraku-cli i18n refresh <PROJECT> {}`", row.line, row.id, row.id)));
        }
        let allowed: BTreeSet<&str> = text.env_paths.iter().map(String::as_str).collect();
        for (language, translation) in catalog.languages.iter().zip(&row.translations) {
            if translation.is_empty() {
                *untranslated.entry(language).or_default() += 1;
                continue;
            }
            match hiraku_text::template::Template::parse(translation) {
                Err(failure) => issues.push(error(format!("line {}: `{}` {language}: {failure}", row.line, row.id))),
                Ok(template) => {
                    for path in template.env_paths().filter(|path| !allowed.contains(path)) {
                        issues.push(error(format!("line {}: `{}` {language} uses #env.{path}, which the original text does not provide", row.line, row.id)));
                    }
                }
            }
        }
    }
    for (language, count) in untranslated {
        issues.push(warning(format!("{language}: {count} untranslated text(s) show the original")));
    }
    issues.sort_by(|a, b| a.severity.cmp(&b.severity));
    issues
}

#[cfg(test)]
mod tests;
