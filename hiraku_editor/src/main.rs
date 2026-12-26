#![cfg_attr(target_arch = "wasm32", allow(dead_code))]

use std::path::PathBuf;
use std::process::ExitCode;

fn print_usage(bin: &str) {
    eprintln!(
        "Usage: {bin} [OPTIONS] [PROJECT_DIR]\n\
         \n\
         Launches the Hiraku Editor Start Screen when no project directory is specified,\n\
         or executes headless project scaffolding / asset import when CLI flags are given.\n\
         \n\
         Options:\n\
           -p, --project-dir <DIR>    Open or target a Hiraku Editor project directory containing project.hson\n\
           -s, --open-script <PATH>   Open a specific script relative to project/\n\
               --new-project <DIR>    Scaffold a new Hiraku Editor project at <DIR> (headless)\n\
               --name <TITLE>         Display title for --new-project (defaults to folder name)\n\
               --canvas <W>x<H>       Canvas size for --new-project (default: 1920x1080)\n\
               --import-asset <FILE>  Import an asset into the target project via asset_import (repeatable, headless)\n\
               --check                Validate project asset catalog and story scripts (headless)\n\
               --deny-warnings        Treat warnings as errors during --check (exits non-zero on any warning)\n\
               --headless             Render editor UI offscreen to a GPU texture without opening a native OS window\n\
               --automation-socket <P> Start local JSONL RPC server on Unix socket <P> for GUI automation & screenshots\n\
               --engine-ipc <ADDR>    Run in headless Engine Runner mode connected to Host IPC endpoint\n\
               --ipc-token <TOKEN>    Authentication token paired with --engine-ipc\n\
               --storage-dir <DIR>    Optional persistent storage root for --engine-ipc\n\
               --start-paused         Start the --engine-ipc runner clock paused\n\
           -h, --help                 Print this help message"
    );
}

struct CliArgs {
    project_dir: Option<PathBuf>,
    open_script: Option<String>,
    new_project: Option<PathBuf>,
    project_name: Option<String>,
    canvas_size: (u32, u32),
    import_assets: Vec<PathBuf>,
    run_check: bool,
    deny_warnings: bool,
    headless_render: bool,
    automation_socket: Option<PathBuf>,
    engine_ipc: Option<String>,
    ipc_token: Option<String>,
    storage_dir: Option<PathBuf>,
    start_paused: bool,
}

fn parse_canvas_size(raw: &str) -> Option<(u32, u32)> {
    let (w, h) = raw.split_once('x').or_else(|| raw.split_once('X'))?;
    let w = w.trim().parse::<u32>().ok()?;
    let h = h.trim().parse::<u32>().ok()?;
    (w > 0 && h > 0).then_some((w, h))
}

fn parse_cli_args() -> Result<CliArgs, (i32, String)> {
    let mut args = std::env::args_os();
    let bin = args
        .next()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "hiraku-editor".to_string());

    let mut project_dir: Option<PathBuf> = None;
    let mut open_script: Option<String> = None;
    let mut new_project: Option<PathBuf> = None;
    let mut project_name: Option<String> = None;
    let mut canvas_size: (u32, u32) = (1920, 1080);
    let mut import_assets: Vec<PathBuf> = Vec::new();
    let mut run_check = false;
    let mut deny_warnings = false;
    let mut headless_render = false;
    let mut automation_socket: Option<PathBuf> = None;
    let mut engine_ipc: Option<String> = None;
    let mut ipc_token: Option<String> = None;
    let mut storage_dir: Option<PathBuf> = None;
    let mut start_paused = false;

    while let Some(arg) = args.next() {
        let s = arg.to_string_lossy();
        if s == "-h" || s == "--help" {
            print_usage(&bin);
            return Err((0, String::new()));
        } else if s == "--project-dir" || s == "-p" {
            let Some(val) = args.next() else {
                return Err((2, format!("error: `{s}` requires a directory path")));
            };
            project_dir = Some(PathBuf::from(val));
        } else if let Some(val) = s.strip_prefix("--project-dir=") {
            project_dir = Some(PathBuf::from(val));
        } else if s == "--open-script" || s == "-s" {
            let Some(val) = args.next() else {
                return Err((2, format!("error: `{s}` requires a script path")));
            };
            open_script = Some(val.to_string_lossy().into_owned());
        } else if let Some(val) = s.strip_prefix("--open-script=") {
            open_script = Some(val.to_string());
        } else if s == "--new-project" {
            let Some(val) = args.next() else {
                return Err((2, "error: `--new-project` requires a directory path".into()));
            };
            new_project = Some(PathBuf::from(val));
        } else if let Some(val) = s.strip_prefix("--new-project=") {
            new_project = Some(PathBuf::from(val));
        } else if s == "--name" {
            let Some(val) = args.next() else {
                return Err((2, "error: `--name` requires a project title".into()));
            };
            project_name = Some(val.to_string_lossy().into_owned());
        } else if let Some(val) = s.strip_prefix("--name=") {
            project_name = Some(val.to_string());
        } else if s == "--canvas" {
            let Some(val) = args.next() else {
                return Err((2, "error: `--canvas` requires <W>x<H>".into()));
            };
            let raw = val.to_string_lossy();
            canvas_size = parse_canvas_size(&raw).ok_or_else(|| {
                (2, format!("error: invalid `--canvas` value `{raw}` (expected e.g. 2560x1440)"))
            })?;
        } else if let Some(val) = s.strip_prefix("--canvas=") {
            canvas_size = parse_canvas_size(val).ok_or_else(|| {
                (2, format!("error: invalid `--canvas` value `{val}` (expected e.g. 2560x1440)"))
            })?;
        } else if s == "--import-asset" {
            let Some(val) = args.next() else {
                return Err((2, "error: `--import-asset` requires a file path".into()));
            };
            import_assets.push(PathBuf::from(val));
        } else if let Some(val) = s.strip_prefix("--import-asset=") {
            import_assets.push(PathBuf::from(val));
        } else if s == "--check" {
            run_check = true;
        } else if s == "--deny-warnings" {
            deny_warnings = true;
        } else if s == "--headless" {
            headless_render = true;
        } else if s == "--automation-socket" {
            let Some(val) = args.next() else {
                return Err((2, "error: `--automation-socket` requires a socket path".into()));
            };
            automation_socket = Some(PathBuf::from(val));
        } else if let Some(val) = s.strip_prefix("--automation-socket=") {
            automation_socket = Some(PathBuf::from(val));
        } else if s == "--engine-ipc" {
            let Some(val) = args.next() else {
                return Err((2, "error: `--engine-ipc` requires an endpoint address".into()));
            };
            engine_ipc = Some(val.to_string_lossy().into_owned());
        } else if let Some(val) = s.strip_prefix("--engine-ipc=") {
            engine_ipc = Some(val.to_string());
        } else if s == "--ipc-token" {
            let Some(val) = args.next() else {
                return Err((2, "error: `--ipc-token` requires a token value".into()));
            };
            ipc_token = Some(val.to_string_lossy().into_owned());
        } else if let Some(val) = s.strip_prefix("--ipc-token=") {
            ipc_token = Some(val.to_string());
        } else if s == "--storage-dir" {
            let Some(val) = args.next() else {
                return Err((2, "error: `--storage-dir` requires a directory path".into()));
            };
            storage_dir = Some(PathBuf::from(val));
        } else if let Some(val) = s.strip_prefix("--storage-dir=") {
            storage_dir = Some(PathBuf::from(val));
        } else if s == "--start-paused" {
            start_paused = true;
        } else if s.starts_with('-') {
            return Err((2, format!("error: unknown option `{s}`")));
        } else if project_dir.is_none() {
            project_dir = Some(PathBuf::from(arg));
        } else {
            return Err((2, format!("error: unexpected positional argument `{s}`")));
        }
    }

    if engine_ipc.is_some() {
        if ipc_token.is_none() {
            return Err((2, "error: `--engine-ipc` requires `--ipc-token <TOKEN>`".into()));
        }
        let Some(dir) = project_dir else {
            return Err((2, "error: `--engine-ipc` requires `--project-dir <DIR>`".into()));
        };
        if !dir.is_dir() {
            return Err((
                1,
                format!("error: project directory does not exist: {}", dir.display()),
            ));
        }
        let abs = hiraku_editor::model::canonicalize_clean(&dir);
        let (resolved_project_dir, resolved_storage_dir) =
            if let Some(structure) = hiraku_editor::model::ProjectStructure::detect(&abs) {
                (
                    structure.assets_dir().to_path_buf(),
                    storage_dir.or(Some(structure.temp_dir)),
                )
            } else {
                (abs, storage_dir)
            };
        return Ok(CliArgs {
            project_dir: Some(resolved_project_dir),
            open_script,
            new_project,
            project_name,
            canvas_size,
            import_assets,
            run_check,
            deny_warnings,
            headless_render,
            automation_socket,
            engine_ipc,
            ipc_token,
            storage_dir: resolved_storage_dir,
            start_paused,
        });
    }

    if deny_warnings && !run_check && import_assets.is_empty() {
        return Err((2, "error: `--deny-warnings` requires `--check`".into()));
    }

    let headless = new_project.is_some() || !import_assets.is_empty() || run_check;
    if !headless && let Some(dir) = project_dir {
        if !dir.is_dir() {
            return Err((
                1,
                format!("error: project directory does not exist: {}", dir.display()),
            ));
        }
        let abs = hiraku_editor::model::canonicalize_clean(&dir);
        if hiraku_editor::model::ProjectStructure::detect(&abs).is_none() {
            return Err((
                1,
                format!(
                    "error: `{}` is not a Hiraku Editor project (expected project.hson and project/settings.hson)",
                    abs.display()
                ),
            ));
        }
        return Ok(CliArgs {
            project_dir: Some(abs),
            open_script,
            new_project,
            project_name,
            canvas_size,
            import_assets,
            run_check,
            deny_warnings,
            headless_render,
            automation_socket,
            engine_ipc,
            ipc_token,
            storage_dir,
            start_paused,
        });
    }

    Ok(CliArgs {
        project_dir,
        open_script,
        new_project,
        project_name,
        canvas_size,
        import_assets,
        run_check,
        deny_warnings,
        headless_render,
        automation_socket,
        engine_ipc,
        ipc_token,
        storage_dir,
        start_paused,
    })
}

fn run_headless(cli: &CliArgs) -> Result<(), String> {
    let target_ws = if let Some(new_dir) = &cli.new_project {
        let title = cli
            .project_name
            .clone()
            .or_else(|| {
                new_dir
                    .file_name()
                    .and_then(|s| s.to_str())
                    .map(ToString::to_string)
            })
            .unwrap_or_else(|| "Untitled Project".to_string());
        let created =
            hiraku_editor::model::scaffold_new_project_at(new_dir, &title, cli.canvas_size)?;
        println!(
            "Scaffolded Hiraku project \"{title}\" ({}x{}) at {}",
            cli.canvas_size.0,
            cli.canvas_size.1,
            created.display()
        );
        created
    } else if let Some(dir) = &cli.project_dir {
        if !dir.is_dir() {
            return Err(format!("project directory does not exist: {}", dir.display()));
        }
        hiraku_editor::model::canonicalize_clean(dir)
    } else {
        return Err("headless command requires `--project-dir <DIR>` or `--new-project <DIR>`".into());
    };

    let structure = hiraku_editor::model::ProjectStructure::detect(&target_ws).ok_or_else(|| {
        format!(
            "`{}` is not a Hiraku Editor project (expected project.hson and project/settings.hson)",
            target_ws.display()
        )
    })?;

    if !cli.import_assets.is_empty() {
        for src in &cli.import_assets {
            let report = hiraku_editor::model::import_asset_auto(structure.assets_dir(), src)?;
            println!("{}", report.summary_line());
            for warn in &report.warnings {
                eprintln!("warning: {warn}");
            }
        }
    }

    if cli.run_check || !cli.import_assets.is_empty() {
        let mut project = hiraku_editor::model::EditorProject::load_directory(&target_ws);
        project.run_diagnostics();
        let report = project.evaluate_check(cli.deny_warnings);
        let cat = &project.assets.engine_catalog;
        println!(
            "Catalog: {} characters, {} textures, {} music, {} sfx, {} fonts ({} errors, {} warnings)",
            cat.characters.len(),
            cat.textures.len(),
            cat.music.len(),
            cat.sfx.len(),
            project.assets.fonts.len(),
            report.error_count,
            report.warning_count,
        );
        for line in &report.formatted_lines {
            eprintln!("{line}");
        }
        if report.error_count > 0 {
            let err_lines: Vec<&str> = report
                .formatted_lines
                .iter()
                .map(String::as_str)
                .filter(|l| l.starts_with("error:"))
                .collect();
            return Err(format!(
                "Editor check failed ({} error(s), {} warning(s)):\n  {}",
                report.error_count,
                report.warning_count,
                err_lines.join("\n  ")
            ));
        }
        hiraku_engine::validate_configured_story_project(
            structure.assets_dir(),
            "settings.hson",
            &project.startup_script,
        )
        .map_err(|e| format!("Engine validation failed: {e}"))?;
        if !report.passed {
            return Err(format!(
                "Editor check failed (`--deny-warnings`): {} warning(s) treated as errors",
                report.warning_count
            ));
        }
        println!("Engine validation: OK");
    }

    Ok(())
}

fn main() -> ExitCode {
    std::cfg_select! {
        target_arch = "wasm32" => {
            let _ = hiraku_editor::run_editor_with_options(hiraku_editor::EditorLaunchOptions::default());
            ExitCode::SUCCESS
        }
        _ => {
            let cli = match parse_cli_args() {
                Ok(cli) => cli,
                Err((code, msg)) => {
                    if !msg.is_empty() {
                        eprintln!("{msg}");
                    }
                    return ExitCode::from(code as u8);
                }
            };
            if let Some(endpoint) = cli.engine_ipc {
                let Some(token) = cli.ipc_token else {
                    eprintln!("error: `--engine-ipc` requires `--ipc-token <TOKEN>`");
                    return ExitCode::from(2);
                };
                let Some(project_dir) = cli.project_dir else {
                    eprintln!("error: `--engine-ipc` requires `--project-dir <DIR>`");
                    return ExitCode::from(2);
                };
                return hiraku_editor::ipc_runner::run_engine_ipc_runner(
                    hiraku_editor::ipc_runner::EngineRunnerArgs {
                        endpoint,
                        token,
                        project_dir,
                        storage_dir: cli.storage_dir,
                        start_paused: cli.start_paused,
                    },
                );
            }
            if cli.new_project.is_some() || !cli.import_assets.is_empty() || cli.run_check {
                return match run_headless(&cli) {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(err) => {
                        eprintln!("error: {err}");
                        ExitCode::from(1)
                    }
                };
            }
            match hiraku_editor::run_editor_with_options(hiraku_editor::EditorLaunchOptions {
                project_root: cli.project_dir,
                initial_script: cli.open_script,
                headless: cli.headless_render,
                automation_socket: cli.automation_socket,
            }) {
                bevy::prelude::AppExit::Success => ExitCode::SUCCESS,
                bevy::prelude::AppExit::Error(code) => ExitCode::from(code.get()),
            }
        }
    }
}
