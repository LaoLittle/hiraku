use clap::Subcommand;
use hiraku_text::catalog::Catalog;
use hiraku_tools::{ToolError, i18n};
use std::path::PathBuf;

#[derive(Subcommand)]
pub enum I18nCommand {
    /// Sync localization.csv with current scripts (keep translations, update matched originals, preserve unmatched rows).
    Export { project: PathBuf },
    /// Record that translations were reviewed against the current script text.
    Refresh {
        project: PathBuf,
        /// Refresh only these ids; omit to refresh every changed row.
        ids: Vec<String>,
    },
    /// Report missing ids, stale or invalid translations and untranslated texts.
    Check { project: PathBuf },
}

struct Project {
    localization: hiraku_engine::ProjectLocalization,
    texts: Vec<i18n::ScriptText>,
    catalog_path: PathBuf,
}

impl Project {
    fn open(root: PathBuf) -> Result<Self, ToolError> {
        let localization =
            hiraku_engine::project_localization(&root, "settings.hson", "startup.hks")?;
        if localization.original.is_none() {
            return Err("settings.hson declares no `localization` section".into());
        }
        let texts = localization
            .texts
            .iter()
            .map(|text| i18n::ScriptText {
                path: text.path.clone(),
                start: text.start,
                id: text.id.clone(),
                source: text.source.clone(),
                env_paths: text.env_paths.clone(),
            })
            .collect();
        let catalog_path = root.join("localization.csv");
        Ok(Self {
            localization,
            texts,
            catalog_path,
        })
    }

    fn catalog(&self) -> Result<Option<Catalog>, ToolError> {
        match std::fs::read_to_string(&self.catalog_path) {
            Ok(text) => Ok(Some(Catalog::parse(&text)?)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn write_catalog(&self, catalog: &Catalog) -> Result<(), ToolError> {
        write_atomically(&self.catalog_path, catalog.to_csv().as_bytes())
    }
}

/// Spreadsheet apps and editors may hold the old file open; never leave it half written.
fn write_atomically(path: &std::path::Path, bytes: &[u8]) -> Result<(), ToolError> {
    let staging = path.with_extension("tmp-hiraku");
    std::fs::write(&staging, bytes)?;
    std::fs::rename(&staging, path)?;
    Ok(())
}

pub fn run(command: I18nCommand) -> Result<(), ToolError> {
    match command {
        I18nCommand::Export { project } => {
            let project = Project::open(project)?;
            let before = project.catalog()?;
            let rows = before.as_ref().map_or(0, |catalog| catalog.rows.len());
            let catalog = i18n::export(before, &project.texts, &project.localization.translations)?;
            project.write_catalog(&catalog)?;
            let unmarked = project
                .texts
                .iter()
                .filter(|text| text.id.is_none())
                .count();
            println!(
                "{} row(s), {} new; {} column(s)",
                catalog.rows.len(),
                catalog.rows.len() - rows,
                catalog.languages.len()
            );
            if unmarked > 0 {
                println!("{unmarked} text(s) had no text id and were skipped");
            }
        }
        I18nCommand::Refresh { project, ids } => {
            let project = Project::open(project)?;
            let mut catalog = project
                .catalog()?
                .ok_or("localization.csv is missing; run `hiraku-cli i18n export`")?;
            let ids: std::collections::HashSet<String> = ids.into_iter().collect();
            let changed = i18n::refresh(
                &mut catalog,
                &project.texts,
                (!ids.is_empty()).then_some(&ids),
            );
            project.write_catalog(&catalog)?;
            println!("refreshed {changed} row(s)");
        }
        I18nCommand::Check { project } => {
            let project = Project::open(project)?;
            let issues = i18n::check(
                project.catalog()?.as_ref(),
                &project.texts,
                &project.localization.translations,
            );
            let errors = issues
                .iter()
                .filter(|issue| issue.severity == i18n::Severity::Error)
                .count();
            for issue in &issues {
                let label = if issue.severity == i18n::Severity::Error {
                    "error"
                } else {
                    "warning"
                };
                println!("{label}: {}", issue.message);
            }
            println!(
                "{} text(s), {errors} error(s), {} warning(s)",
                project.texts.len(),
                issues.len() - errors
            );
            if errors > 0 {
                return Err(format!("{errors} localization error(s)").into());
            }
        }
    }
    Ok(())
}
