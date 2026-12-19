mod analyze;
mod fmt;
mod hdp;
mod i18n;

use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "hiraku-cli", version, about = "Hiraku content tooling")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Format HKS files or directories recursively (stdout by default).
    Fmt(fmt::Format),
    /// Manage a project's translation catalog.
    #[command(subcommand)]
    I18n(i18n::I18nCommand),
    /// Pack, list or verify HDP archives.
    #[command(subcommand)]
    Hdp(hdp::Hdp),
    /// Summarize image dependencies in a project directory.
    Analyze { source: PathBuf },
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

fn run() -> Result<(), hiraku_tools::ToolError> {
    match Cli::parse().command {
        Command::Fmt(args) => args.run()?,
        Command::Hdp(command) => command.run()?,
        Command::Analyze { source } => analyze::run(&source)?,
        Command::I18n(command) => i18n::run(command)?,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn hdp_arguments() {
        let parse = |args: &str| {
            Cli::try_parse_from(std::iter::once("hiraku-cli").chain(args.split_whitespace()))
        };
        for cmd in [
            "hdp pack src out",
            "hdp pack src out --bytecode",
            "hdp pack src out --uastc --bytecode",
            "hdp list out",
            "hdp verify out",
        ] {
            assert!(parse(cmd).is_ok());
            assert!(parse(&format!("{cmd} --passphrase abc --key def")).is_err());
            assert!(parse(&format!("{cmd} --unknown")).is_err());
        }
        for flags in [
            "--no-cache",
            "--cache-dir cache",
            "--volume-size 0",
            "--uastc --cache-dir cache --no-cache",
        ] {
            assert!(parse(&format!("hdp pack src out {flags}")).is_err());
        }
        for action in ["pack", "list", "verify"] {
            let legacy = format!("hdp-{action}");
            assert!(Cli::try_parse_from(["hiraku-cli", &legacy, "out"]).is_err());
        }
    }
}
