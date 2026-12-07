//! Opt-in black-box story/UI test. The parent never changes the test runner's
//! cwd; all profile/autosave IO belongs to a fresh, disposable child process.
mod driver;
mod interaction;
mod plan;

use std::{env, fs, path::PathBuf, process::Command, sync::Arc};

#[test]
#[ignore = "requires HIRAKU_PLAYTHROUGH_HDP pointing to a game package"]
fn packaged_game() -> Result<(), String> {
    in_asset_sandbox("HIRAKU_PLAYTHROUGH_HDP", "playthrough::packaged_game", run_game)
}

fn in_asset_sandbox(variable: &str, test: &str, run: impl FnOnce(PathBuf) -> Result<(), String>) -> Result<(), String> {
    const CHILD: &str = "HIRAKU_PLAYTHROUGH_SANDBOX";
    let assets = fs::canonicalize(env::var_os(variable).ok_or_else(|| format!("set {variable}"))?)
        .map_err(|e| format!("open {variable}: {e}"))?;
    if let Some(dir) = env::var_os(CHILD) {
        check_sandbox(PathBuf::from(dir))?;
        return run(assets);
    }
    let dir = env::temp_dir().join(format!("hiraku-playthrough-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&dir).map_err(|e| e.to_string())?;
    let result = (|| {
        let status = Command::new(env::current_exe().map_err(|e| e.to_string())?)
            .args(["--exact", test, "--ignored", "--nocapture", "--test-threads=1"])
            .env(variable, assets).env(CHILD, fs::canonicalize(&dir).map_err(|e| e.to_string())?)
            .current_dir(&dir).status().map_err(|e| e.to_string())?;
        if status.success() { Ok(()) } else { Err(format!("playthrough child exited {status}")) }
    })();
    fs::remove_dir_all(dir).map_err(|e| format!("remove playthrough scratch data: {e}"))?;
    result
}

fn run_game(package: PathBuf) -> Result<(), String> {
    let vfs = if package.is_dir() {
        crate::vfs::HdpVfs::new_with_config(package, "settings.hson", "startup.hks")
    } else {
        package_vfs(package)?
    };
    let startup = vfs.load_startup_script_path().map_err(|e| e.to_string())?;
    let entry = env::var("HIRAKU_ENTRY").map(|entry| vfs.resolve_path(Some(&startup), &entry)).unwrap_or(startup);
    play(vfs, entry, interaction::Player::default())
}

fn check_sandbox(dir: PathBuf) -> Result<(), String> {
    let cwd = env::current_dir().and_then(fs::canonicalize).map_err(|e| e.to_string())?;
    let temp = fs::canonicalize(env::temp_dir()).map_err(|e| e.to_string())?;
    if cwd != dir || cwd.parent() != Some(temp.as_path())
        || !cwd.file_name().is_some_and(|s| s.to_string_lossy().starts_with("hiraku-playthrough-")) {
        return Err("refusing to run outside the isolated storage directory".into());
    }
    Ok(())
}

#[test]
#[ignore = "requires loose game assets, a scripted input plan, and a disposable storage directory"]
fn directory_game() -> Result<(), String> {
    check_sandbox(env::var_os("HIRAKU_PLAYTHROUGH_SANDBOX").ok_or("missing sandbox")?.into())?;
    let root = fs::canonicalize(env::var_os("HIRAKU_PLAYTHROUGH_ASSETS").ok_or("missing asset directory")?).map_err(|e| e.to_string())?;
    let plan = hiraku_script::hson::from_str(&env::var("HIRAKU_PLAYTHROUGH_PLAN").map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let vfs = crate::vfs::HdpVfs::new_with_config(root, "settings.hson", "startup.hks");
    let startup = vfs.load_startup_script_path().map_err(|e| e.to_string())?;
    let emitted = &crate::script::DIAGNOSTICS_EMITTED;
    let initial = emitted.load(std::sync::atomic::Ordering::Relaxed);
    play(vfs, startup, interaction::Player::scripted(plan))?;
    if emitted.load(std::sync::atomic::Ordering::Relaxed) != initial { return Err("script/UI diagnostic emitted during playthrough (see log)".into()); }
    futures_lite::future::block_on(hiraku_storage::wait_for_durability()).map_err(|e| e.to_string())
}

fn package_vfs(package: PathBuf) -> Result<crate::vfs::HdpVfs, String> {
    let root = package.parent().ok_or("package has no parent directory")?;
    let name = package.file_name().and_then(|s| s.to_str()).ok_or("invalid HDP file name")?;
    let prefix = format!("hdp://{name}/");
    let settings = format!("{prefix}settings.hson");
    let startup = format!("{prefix}startup.hks");
    let store = crate::vfs::HdpArchiveStore::default();
    let archive = hiraku_hdp::Archive::open(&package).map_err(|e| e.to_string())?;
    store.publish(Arc::new(archive), package.clone()).map_err(|_| "game package already mounted")?;
    Ok(crate::vfs::HdpVfs::new_with_config_and_store(root, settings, startup, store))
}

fn play(vfs: crate::vfs::HdpVfs, entry: String, mut player: interaction::Player) -> Result<(), String> {
    use bevy::ecs::system::RunSystemOnce;
    let mut world = bevy::prelude::World::new();
    world.insert_resource(crate::RuntimeLaunchConfig { storage_namespace: "hiraku-playthrough".into(), ..Default::default() });
    bevy::tasks::IoTaskPool::get_or_init(|| bevy::tasks::TaskPoolBuilder::new().num_threads(2).build());
    world.run_system_once(crate::storage::initialize_runtime_storage).map_err(|e| e.to_string())?;
    let textures = crate::texture::load_texture_catalog(&vfs).map_err(|e| e.to_string())?;
    let terms = crate::glossary::load_term_catalog(&vfs).map_err(|e| e.to_string())?;
    let (live, peak) = crate::runtime_benchmarks::take_heap();
    eprintln!("START entry={entry} renderer=none audio=none heap_live={live} heap_peak={peak}");
    driver::run(&vfs, &entry, &textures, &terms, &mut player).map(|_| ())
}
