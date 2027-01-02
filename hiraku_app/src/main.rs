use std::path::PathBuf;

fn main() -> bevy::prelude::AppExit {
    if let Some(arg) = std::env::args_os().nth(1) {
        let path = PathBuf::from(arg);
        if let Some(config) = hiraku_app::launch_config_for_cli_path(&path) {
            return hiraku_app::run_app(config);
        }
    }
    hiraku_app::run_launcher()
}
