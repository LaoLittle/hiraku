fn main() -> bevy::prelude::AppExit {
    let config = hiraku_engine::RuntimeLaunchConfig::default();
    hiraku_app::run_app(config)
}
