use std::{error::Error, path::PathBuf};

use clap::{Parser, Subcommand};
use hiraku_hdp::{
    Archive, CompressionMethod, CompressionOptions, EncryptionOptions, FileOptions, HdpKey,
    PackOptions, pack_directory_to_with,
};

#[derive(Parser)]
#[command(name = "hiraku", about = "Hiraku content tooling")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Format an HKS source file (stdout unless --write or --check is supplied).
    Fmt {
        file: PathBuf,
        #[arg(long, conflicts_with = "write")]
        check: bool,
        #[arg(long)]
        write: bool,
        #[arg(long, default_value_t = 4, value_parser = clap::value_parser!(u8).range(1..=16))]
        indent_width: u8,
    },
    /// Build a Hiraku Data Package from a directory.
    HdpPack {
        source: PathBuf,
        output: PathBuf,
        /// Maximum physical volume size in bytes. Omit for one desktop file.
        #[arg(long)]
        volume_size: Option<usize>,
        #[arg(long, default_value_t = 1024 * 1024)]
        chunk_size: usize,
        #[arg(long, default_value_t = 3)]
        zstd_level: i32,
        /// Path or directory prefix that must be stored in volume zero.
        #[arg(long)]
        bootstrap: Vec<String>,
        /// File extension (without a leading dot) to keep in volume zero.
        #[arg(long)]
        bootstrap_extension: Vec<String>,
        /// Encrypt package index and chunks with ChaCha20-Poly1305 using a passphrase.
        #[arg(long, conflicts_with = "key")]
        passphrase: Option<String>,
        /// Encrypt package index and chunks with ChaCha20-Poly1305 using a 64-hex-char 256-bit key.
        #[arg(long, conflicts_with = "passphrase")]
        key: Option<String>,
    },
    /// Print the index of an HDP package.
    HdpList {
        package: PathBuf,
        #[arg(long, conflicts_with = "key")]
        passphrase: Option<String>,
        #[arg(long, conflicts_with = "passphrase")]
        key: Option<String>,
    },
    /// Decode and checksum every file in an HDP package.
    HdpVerify {
        package: PathBuf,
        #[arg(long, conflicts_with = "key")]
        passphrase: Option<String>,
        #[arg(long, conflicts_with = "passphrase")]
        key: Option<String>,
    },
    /// Translation workflow for a loose project (directory with settings.hson).
    I18n {
        #[command(subcommand)]
        command: I18nCommand,
    },
}

#[derive(Subcommand)]
enum I18nCommand {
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

fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            // Result's default termination handler formats errors with Debug,
            // which escapes ANSI in rendered script diagnostics.
            if let Err(output_error) =
                hiraku_script::emit_rendered_diagnostic("hiraku-cli failed:", &error.to_string())
            {
                eprintln!("failed to write diagnostic to stderr: {output_error}");
            }
            std::process::ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    match Cli::parse().command {
        Command::Fmt {
            file,
            check,
            write,
            indent_width,
        } => {
            let source = std::fs::read_to_string(&file)?;
            let formatted = hiraku_script::format::format_source(
                &source,
                hiraku_script::format::FormatOptions {
                    indent_width: indent_width as usize,
                    insert_spaces: true,
                },
            )
            .map_err(|errors| {
                let mut sources = hiraku_script::SourceMap::new();
                let id = sources.insert(file.to_string_lossy().into_owned(), source.clone());
                let diagnostics = errors
                    .iter()
                    .map(|error| error.diagnostic(id.clone()))
                    .collect::<Vec<_>>();
                hiraku_script::render_diagnostics(
                    &diagnostics,
                    &sources,
                    hiraku_script::RenderOptions::terminal(),
                )
            })?;
            if check {
                if source != formatted {
                    return Err(format!("{} needs formatting", file.display()).into());
                }
            } else if write {
                if source != formatted {
                    std::fs::write(&file, formatted)?;
                }
            } else {
                use std::io::Write;
                std::io::stdout().lock().write_all(formatted.as_bytes())?;
            }
        }
        Command::HdpPack {
            source,
            output,
            volume_size,
            chunk_size,
            zstd_level,
            bootstrap,
            bootstrap_extension,
            passphrase,
            key,
        } => {
            let encryption = parse_cli_hdp_key(passphrase, key)?
                .map(EncryptionOptions::chacha20_poly1305);
            let package = pack_directory_to_with(
                source,
                &output,
                PackOptions {
                    chunk_size,
                    max_volume_size: volume_size,
                    compression: CompressionOptions {
                        method: CompressionMethod::ZSTD,
                        level: zstd_level,
                        ..Default::default()
                    },
                    encryption,
                    ..Default::default()
                },
                |path| FileOptions {
                    bootstrap: bootstrap.iter().any(|prefix| path_matches(path, prefix))
                        || bootstrap_extension
                            .iter()
                            .any(|extension| path_has_extension(path, extension)),
                    ..Default::default()
                },
            )?;
            let stored = package.stored_size();
            let decoded = package
                .index
                .files
                .values()
                .map(|file| file.decoded_size)
                .sum::<u64>();
            println!(
                "packed {} files into {} volume(s){}: {} -> {} bytes",
                package.index.files.len(),
                package.volume_count(),
                if package.index.encrypted { " (encrypted)" } else { "" },
                decoded,
                stored
            );
        }
        Command::HdpList {
            package,
            passphrase,
            key,
        } => {
            let hdp_key = parse_cli_hdp_key(passphrase, key)?;
            let archive = Archive::open_with_key(package, hdp_key.as_ref())?;
            let index = archive.index();
            for (path, file) in &index.files {
                let chunks = index.file_chunks(file);
                let stored = chunks
                    .iter()
                    .map(|chunk| u64::from(chunk.stored_size))
                    .sum::<u64>();
                let volumes = chunks
                    .iter()
                    .map(|chunk| chunk.volume.to_string())
                    .collect::<std::collections::BTreeSet<_>>()
                    .into_iter()
                    .collect::<Vec<_>>()
                    .join(",");
                let kind = if file.is_solid() {
                    format!("solid#{}@{}", file.chunk_start, file.chunk_count)
                } else {
                    format!("{} chunk(s)", chunks.len())
                };
                println!(
                    "{}\t{}\t{}\t{}\tvolume(s) {}",
                    path,
                    file.decoded_size,
                    stored,
                    kind,
                    volumes
                );
            }
        }
        Command::HdpVerify {
            package,
            passphrase,
            key,
        } => {
            let hdp_key = parse_cli_hdp_key(passphrase, key)?;
            let archive = Archive::open_with_key(package, hdp_key.as_ref())?;
            for path in archive.files() {
                archive.read_file(path)?;
            }
            println!(
                "verified {} files across {} volume(s){}",
                archive.index().files.len(),
                archive.index().volume_count,
                if archive.index().encrypted { " (encrypted)" } else { "" }
            );
        }
        Command::I18n { command } => run_i18n(command)?,
    }
    Ok(())
}

struct Project {
    localization: hiraku_engine::ProjectLocalization,
    texts: Vec<hiraku_cli::i18n::ScriptText>,
    catalog_path: PathBuf,
}

impl Project {
    fn open(root: PathBuf) -> Result<Self, Box<dyn Error>> {
        let localization = hiraku_engine::project_localization(&root, "settings.hson", "startup.hks")?;
        if localization.original.is_none() {
            return Err("settings.hson declares no `localization` section".into());
        }
        let texts = localization.texts.iter().map(|text| hiraku_cli::i18n::ScriptText {
            path: text.path.clone(),
            start: text.start,
            id: text.id.clone(),
            source: text.source.clone(),
            env_paths: text.env_paths.clone(),
        }).collect();
        let catalog_path = root.join("localization.csv");
        Ok(Self { localization, texts, catalog_path })
    }

    fn catalog(&self) -> Result<Option<hiraku_text::catalog::Catalog>, Box<dyn Error>> {
        match std::fs::read_to_string(&self.catalog_path) {
            Ok(text) => Ok(Some(hiraku_text::catalog::Catalog::parse(&text)?)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn write_catalog(&self, catalog: &hiraku_text::catalog::Catalog) -> Result<(), Box<dyn Error>> {
        write_atomically(&self.catalog_path, catalog.to_csv().as_bytes())
    }
}

/// Spreadsheet apps and editors may hold the old file open; never leave it half written.
fn write_atomically(path: &std::path::Path, bytes: &[u8]) -> Result<(), Box<dyn Error>> {
    let staging = path.with_extension("tmp-hiraku");
    std::fs::write(&staging, bytes)?;
    std::fs::rename(&staging, path)?;
    Ok(())
}

fn run_i18n(command: I18nCommand) -> Result<(), Box<dyn Error>> {
    use hiraku_cli::i18n;
    match command {
        I18nCommand::Export { project } => {
            let project = Project::open(project)?;
            let before = project.catalog()?;
            let rows = before.as_ref().map_or(0, |catalog| catalog.rows.len());
            let catalog = i18n::export(before, &project.texts, &project.localization.translations)?;
            project.write_catalog(&catalog)?;
            let unmarked = project.texts.iter().filter(|text| text.id.is_none()).count();
            println!("{} row(s), {} new; {} column(s)", catalog.rows.len(), catalog.rows.len() - rows, catalog.languages.len());
            if unmarked > 0 {
                println!("{unmarked} text(s) had no text id and were skipped");
            }
        }
        I18nCommand::Refresh { project, ids } => {
            let project = Project::open(project)?;
            let mut catalog = project.catalog()?.ok_or("localization.csv is missing; run `hiraku i18n export`")?;
            let ids: std::collections::HashSet<String> = ids.into_iter().collect();
            let changed = i18n::refresh(&mut catalog, &project.texts, (!ids.is_empty()).then_some(&ids));
            project.write_catalog(&catalog)?;
            println!("refreshed {changed} row(s)");
        }
        I18nCommand::Check { project } => {
            let project = Project::open(project)?;
            let issues = i18n::check(project.catalog()?.as_ref(), &project.texts, &project.localization.translations);
            let errors = issues.iter().filter(|issue| issue.severity == i18n::Severity::Error).count();
            for issue in &issues {
                let label = if issue.severity == i18n::Severity::Error { "error" } else { "warning" };
                println!("{label}: {}", issue.message);
            }
            println!("{} text(s), {errors} error(s), {} warning(s)", project.texts.len(), issues.len() - errors);
            if errors > 0 {
                return Err(format!("{errors} localization error(s)").into());
            }
        }
    }
    Ok(())
}

fn parse_cli_hdp_key(
    passphrase: Option<String>,
    key_hex: Option<String>,
) -> Result<Option<HdpKey>, Box<dyn Error>> {
    match (passphrase, key_hex) {
        (Some(pass), None) => Ok(Some(HdpKey::passphrase(pass))),
        (None, Some(hex)) => Ok(Some(HdpKey::from_hex(&hex)?)),
        (None, None) => Ok(None),
        (Some(_), Some(_)) => Err("specify only one of --passphrase or --key".into()),
    }
}

fn path_matches(path: &str, prefix: &str) -> bool {
    let prefix = prefix.trim_matches('/');
    path == prefix
        || path
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn path_has_extension(path: &str, extension: &str) -> bool {
    let extension = extension.trim_start_matches('.');
    !extension.is_empty() && path.ends_with(&format!(".{extension}"))
}
