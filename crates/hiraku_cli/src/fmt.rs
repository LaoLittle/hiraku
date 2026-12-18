use hiraku_tools::ToolError;
use std::path::PathBuf;

#[derive(clap::Args)]
pub struct Format {
    #[arg(required = true)]
    paths: Vec<PathBuf>,
    /// Fail if a script needs formatting.
    #[arg(long, conflicts_with = "write")]
    check: bool,
    /// Replace changed scripts in place.
    #[arg(long)]
    write: bool,
    #[arg(long, value_name = "N", default_value_t = 4, value_parser = clap::value_parser!(u8).range(1..=16))]
    indent_width: u8,
}

impl Format {
    pub fn run(self) -> Result<(), ToolError> {
        let Self {
            paths,
            check,
            write,
            indent_width,
        } = self;
        for file in hiraku_tools::fmt::scripts(&paths)? {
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

        Ok(())
    }
}
