//! Translation catalog exchanged as spreadsheet-friendly CSV.
//!
//! The header is `id,original,<language>...`. `original` records the source
//! text a row was translated from; a script edit makes the row stale instead of
//! silently reusing an outdated translation. Empty cells are untranslated.

use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("localization catalog line {line}: {message}")]
pub struct CatalogError {
    pub line: usize,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CatalogRow {
    pub id: String,
    pub original: String,
    /// Aligned with [`Catalog::languages`]; an empty cell means untranslated.
    pub translations: Vec<String>,
    /// One-based line where the row starts, for diagnostics.
    pub line: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Catalog {
    pub languages: Vec<String>,
    pub rows: Vec<CatalogRow>,
}

impl Catalog {
    pub fn parse(text: &str) -> Result<Self, CatalogError> {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut records = Records { text, offset: 0, line: 1 };
        let Some((line, header)) = records.next_record()? else {
            return Err(CatalogError { line: 1, message: "missing `id,original,...` header".into() });
        };
        if header.len() < 2 || header[0] != "id" || header[1] != "original" {
            return Err(CatalogError { line, message: "header must start with `id,original`".into() });
        }
        let languages = header[2..].to_vec();
        let mut seen = HashSet::new();
        for language in &languages {
            if language.is_empty() || !seen.insert(language.as_str()) {
                return Err(CatalogError { line, message: format!("empty or duplicate language column `{language}`") });
            }
        }
        let mut rows = Vec::new();
        let mut ids = HashSet::new();
        while let Some((line, mut fields)) = records.next_record()? {
            if fields.iter().all(String::is_empty) {
                continue;
            }
            if fields.len() > header.len() {
                return Err(CatalogError { line, message: format!("expected {} columns, found {}", header.len(), fields.len()) });
            }
            // Spreadsheets drop trailing empty cells.
            fields.resize(header.len(), String::new());
            let mut fields = fields.into_iter();
            let id = fields.next().unwrap_or_default();
            let original = fields.next().unwrap_or_default();
            if id.is_empty() {
                return Err(CatalogError { line, message: "row has an empty id".into() });
            }
            if !ids.insert(id.clone()) {
                return Err(CatalogError { line, message: format!("duplicate id `{id}`") });
            }
            rows.push(CatalogRow { id, original, translations: fields.collect(), line });
        }
        Ok(Self { languages, rows })
    }

    /// UTF-8 with a BOM and CRLF rows, which Excel opens without an import
    /// wizard. Every field is quoted so leading zeros and spaces survive.
    pub fn to_csv(&self) -> String {
        let mut output = String::from('\u{feff}');
        let mut row = |fields: &mut dyn Iterator<Item = &str>| {
            for (index, field) in fields.enumerate() {
                if index > 0 {
                    output.push(',');
                }
                output.push('"');
                output.push_str(&field.replace('"', "\"\""));
                output.push('"');
            }
            output.push_str("\r\n");
        };
        row(&mut ["id", "original"].into_iter().chain(self.languages.iter().map(String::as_str)));
        for entry in &self.rows {
            row(&mut [entry.id.as_str(), entry.original.as_str()].into_iter()
                .chain(entry.translations.iter().map(String::as_str)));
        }
        output
    }

    pub fn column(&self, language: &str) -> Option<usize> {
        self.languages.iter().position(|candidate| candidate == language)
    }

    /// Resolves each id through `chain` (the requested language, then its
    /// fallbacks). Ids missing from every column keep their source text.
    pub fn translations(&self, chain: &[&str]) -> HashMap<Box<str>, Box<str>> {
        let columns: Vec<_> = chain.iter().filter_map(|language| self.column(language)).collect();
        let mut table = HashMap::new();
        if columns.is_empty() {
            return table;
        }
        for row in &self.rows {
            if let Some(text) = columns.iter().map(|column| &row.translations[*column]).find(|text| !text.is_empty()) {
                table.insert(row.id.as_str().into(), text.as_str().into());
            }
        }
        table
    }
}

struct Records<'a> {
    text: &'a str,
    offset: usize,
    line: usize,
}

impl Records<'_> {
    fn next_record(&mut self) -> Result<Option<(usize, Vec<String>)>, CatalogError> {
        if self.offset >= self.text.len() {
            return Ok(None);
        }
        let start_line = self.line;
        let bytes = self.text.as_bytes();
        let mut fields = Vec::new();
        let mut field = String::new();
        let mut quoted = false;
        let mut at_field_start = true;
        let mut cursor = self.offset;
        loop {
            let Some(ch) = self.text[cursor..].chars().next() else {
                if quoted {
                    return Err(CatalogError { line: start_line, message: "unterminated quoted field".into() });
                }
                fields.push(field);
                self.offset = cursor;
                return Ok(Some((start_line, fields)));
            };
            let width = ch.len_utf8();
            if quoted {
                if ch == '"' {
                    if bytes.get(cursor + 1) == Some(&b'"') {
                        field.push('"');
                        cursor += 2;
                    } else {
                        quoted = false;
                        cursor += 1;
                        if !matches!(bytes.get(cursor), None | Some(b',' | b'\r' | b'\n')) {
                            return Err(CatalogError { line: self.line, message: "text after a closing quote".into() });
                        }
                    }
                    continue;
                }
                if ch == '\n' {
                    self.line += 1;
                }
                field.push(ch);
                cursor += width;
                continue;
            }
            match ch {
                '"' if at_field_start => {
                    quoted = true;
                    at_field_start = false;
                    cursor += 1;
                }
                ',' => {
                    fields.push(std::mem::take(&mut field));
                    at_field_start = true;
                    cursor += 1;
                }
                '\r' | '\n' => {
                    cursor += if ch == '\r' && bytes.get(cursor + 1) == Some(&b'\n') { 2 } else { 1 };
                    self.line += 1;
                    fields.push(field);
                    self.offset = cursor;
                    return Ok(Some((start_line, fields)));
                }
                '"' => return Err(CatalogError { line: self.line, message: "quote inside an unquoted field".into() }),
                _ => {
                    at_field_start = false;
                    field.push(ch);
                    cursor += width;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
