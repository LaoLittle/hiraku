use std::path::PathBuf;

fn main() -> bevy::prelude::AppExit {
    if let Some(arg) = std::env::args_os().nth(1) {
        let path = PathBuf::from(arg);
        if path.is_dir() {
            let config = hiraku_engine::RuntimeLaunchConfig::directory(
                path.to_string_lossy().into_owned(),
            );
            return hiraku_app::run_app(config);
        }
        if path.is_file() {
            let file_name = path
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|n| !n.is_empty())
                .unwrap_or("main.hdp");
            let asset_root = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| ".".to_string());
            let mut config = hiraku_engine::RuntimeLaunchConfig::default();
            config.asset_root = asset_root;
            config.settings_path = format!("hdp://{file_name}/settings.hson");
            config.default_startup_script = format!("hdp://{file_name}/startup.hks");
            return hiraku_app::run_app(config);
        }
    }
    hiraku_app::run_launcher()
}
