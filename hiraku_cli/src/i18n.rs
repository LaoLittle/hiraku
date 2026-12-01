//! Translation workflow over the engine's typed list of translatable texts.
//!
//! * `stamp` gives every unmarked text a stable `@id("<file>.<NNN>")`. A
//!   catalog row of the same file whose id no script uses any more and whose
//!   `original` is exactly this text is reclaimed, so regenerating a file and
//!   stamping it again keeps its ids and translations. Otherwise numbers
//!   continue after every id ever written, never pairing a translation with
//!   different text.
//! * `export` adds new ids to `localization.csv` and keeps translations,
//!   including rows whose text was deleted from the scripts.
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

/// `scripts/chapter01/adv01.hks` -> `scripts.chapter01.adv01`.
pub fn id_prefix(path: &str) -> String {
    let stem = path.strip_suffix(".ui.hks").or_else(|| path.strip_suffix(".hks")).unwrap_or(path);
    stem.split('/')
        .filter(|part| !part.is_empty())
        .map(|part| part.chars().map(|ch| if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' { ch } else { '_' }).collect::<String>())
        .collect::<Vec<_>>()
        .join(".")
}

fn numbered<'a>(id: &'a str, prefix: &str) -> Option<u64> {
    id.strip_prefix(prefix)?.strip_prefix('.')?.parse().ok()
}

/// Insertions per file: byte offset and the `@id(...) ` annotation to insert.
pub fn stamp(texts: &[ScriptText], catalog: Option<&Catalog>) -> BTreeMap<String, Vec<(usize, String)>> {
    let in_scripts: HashSet<&str> = texts.iter().filter_map(|text| text.id.as_deref()).collect();
    let rows = catalog.map_or(&[][..], |catalog| catalog.rows.as_slice());
    // Orphaned rows by (file prefix, original text), in catalog order.
    let mut orphans: HashMap<(String, &str), std::collections::VecDeque<&str>> = HashMap::new();
    for row in rows.iter().filter(|row| !in_scripts.contains(row.id.as_str())) {
        if let Some((prefix, number)) = row.id.rsplit_once('.') && number.parse::<u64>().is_ok() {
            orphans.entry((prefix.to_owned(), row.original.as_str())).or_default().push_back(&row.id);
        }
    }
    let mut next: HashMap<String, u64> = HashMap::new();
    let mut edits: BTreeMap<String, Vec<(usize, String)>> = BTreeMap::new();
    for text in texts.iter().filter(|text| text.id.is_none()) {
        let prefix = id_prefix(&text.path);
        let id = match orphans.get_mut(&(prefix.clone(), text.source.as_str())).and_then(|ids| ids.pop_front()) {
            Some(id) => id.to_owned(),
            None => {
                let counter = next.entry(prefix.clone()).or_insert_with(|| {
                    in_scripts.iter().copied().chain(rows.iter().map(|row| row.id.as_str()))
                        .filter_map(|id| numbered(id, &prefix)).max().map_or(1, |max| max + 1)
                });
                let id = format!("{prefix}.{counter:03}");
                *counter += 1;
                id
            }
        };
        edits.entry(text.path.clone()).or_default().push((text.start, format!("@id({}) ", quote(&id))));
    }
    edits
}

fn quote(id: &str) -> String {
    format!("\"{id}\"")
}

/// Applies `stamp` insertions without disturbing other bytes.
pub fn apply(source: &str, insertions: &[(usize, String)]) -> String {
    let mut output = String::with_capacity(source.len() + insertions.iter().map(|(_, text)| text.len()).sum::<usize>());
    let mut sorted: Vec<_> = insertions.iter().collect();
    sorted.sort_by_key(|(offset, _)| *offset);
    let mut cursor = 0;
    for (offset, text) in sorted {
        output.push_str(&source[cursor..*offset]);
        output.push_str(text);
        cursor = *offset;
    }
    output.push_str(&source[cursor..]);
    output
}

/// Columns for every declared language except the scripts' own.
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
    let mut known: HashSet<String> = catalog.rows.iter().map(|row| row.id.clone()).collect();
    for text in texts {
        let Some(id) = &text.id else { continue };
        if known.insert(id.clone()) {
            catalog.rows.push(CatalogRow {
                id: id.clone(),
                original: text.source.clone(),
                translations: vec![String::new(); catalog.languages.len()],
                line: 0,
            });
        }
    }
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
    let mut ids: HashMap<&str, &ScriptText> = HashMap::new();
    for text in texts {
        match &text.id {
            None => issues.push(error(format!("{}: text at byte {} has no @id; run `hiraku i18n stamp`", text.path, text.start))),
            Some(id) => if let Some(first) = ids.get(id.as_str()) {
                // One text may be marked wherever it appears (a speaker name).
                if first.source != text.source {
                    issues.push(error(format!("@id `{id}` marks different text in {} and {}", first.path, text.path)));
                }
            } else {
                ids.insert(id.as_str(), text);
            },
        }
    }
    let Some(catalog) = catalog else {
        if !languages.is_empty() && !ids.is_empty() {
            issues.push(error("localization.csv is missing; run `hiraku i18n export`".into()));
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
        issues.push(error(format!("@id `{id}` has no localization.csv row; run `hiraku i18n export`")));
    }
    for row in &catalog.rows {
        let Some(text) = ids.get(row.id.as_str()) else {
            issues.push(warning(format!("line {}: `{}` is no longer used by any script", row.line, row.id)));
            continue;
        };
        if row.original != text.source {
            issues.push(warning(format!("line {}: `{}` changed since translation; review, then `hiraku i18n refresh {}`", row.line, row.id, row.id)));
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
