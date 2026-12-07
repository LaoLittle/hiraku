use std::{fs, process::Command};

#[test]
fn bare_output_filename_supports_single_and_split_packages() {
    let dir = tempfile::tempdir().expect("fixture");
    fs::create_dir(dir.path().join("assets")).expect("source");
    let script = "let alice = 1\n";
    fs::write(dir.path().join("assets/startup.hks"), script).expect("script");
    fs::write(dir.path().join("assets/payload.bin"), vec![42; 16384]).expect("payload");
    for volume_size in ["4096", "0"] {
        let result = Command::new(env!("CARGO_BIN_EXE_hiraku-tools"))
            .current_dir(dir.path())
            .args([
                "pack",
                "assets/",
                "main.hdp",
                "--compression",
                "none",
                "--chunk-size",
                "512",
                "--volume-size",
                volume_size,
            ])
            .output()
            .expect("run pack");
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let archive = hiraku_hdp::Archive::open(dir.path().join("main.hdp")).expect("archive");
        assert_eq!(
            archive.read_file("startup.hks").expect("script"),
            script.as_bytes()
        );
        assert_eq!(
            archive.read_file("payload.bin").expect("payload"),
            vec![42; 16384]
        );
    }
    assert!(
        !dir.path().join("main.hdp.1").exists(),
        "obsolete split volumes are removed"
    );
}

#[test]
fn cli_packs_and_rejects_unknown_options_without_creating_output() {
    let dir = tempfile::tempdir().expect("fixture");
    let source = dir.path().join("source");
    fs::create_dir(&source).expect("source");
    fs::write(source.join("startup.hks"), "let alice = 1").expect("script");
    let output = dir.path().join("test.hdp");
    let result = Command::new(env!("CARGO_BIN_EXE_hiraku-tools"))
        .arg("pack")
        .arg(&source)
        .arg(&output)
        .args([
            "--no-uastc",
            "--compression",
            "none",
            "--chunk-size",
            "128",
            "--volume-size",
            "4096",
        ])
        .output()
        .expect("run pack");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let archive = hiraku_hdp::Archive::open(&output).expect("archive");
    assert_eq!(
        archive.read_file("startup.hks").expect("script"),
        b"let alice = 1"
    );
    let bad = dir.path().join("bad.hdp");
    let result = Command::new(env!("CARGO_BIN_EXE_hiraku-tools"))
        .arg("pack")
        .arg(&source)
        .arg(&bad)
        .args(["--unknown", "1"])
        .output()
        .expect("invalid invocation");
    assert!(!result.status.success());
    assert!(!bad.exists());
    assert!(
        hiraku_tools::pack::directory(&source, &source.join("recursive.hdp"), Default::default())
            .is_err()
    );
}

#[test]
fn cli_accepts_cache_dir_and_no_cache_flags() {
    let dir = tempfile::tempdir().expect("fixture");
    let source = dir.path().join("source");
    fs::create_dir(&source).expect("source");
    fs::write(source.join("startup.hks"), "let alice = 1").expect("script");
    let cache = dir.path().join("custom_cache");
    for (name, extra) in [
        ("cached.hdp", vec!["--cache-dir", cache.to_str().unwrap()]),
        ("uncached.hdp", vec!["--no-cache"]),
    ] {
        let output = dir.path().join(name);
        let result = Command::new(env!("CARGO_BIN_EXE_hiraku-tools"))
            .arg("pack")
            .arg(&source)
            .arg(&output)
            .arg("--no-uastc")
            .args(&extra)
            .output()
            .expect("run pack");
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
}

#[cfg(feature = "uastc")]
#[test]
fn cli_uastc_pack_populates_and_reuses_default_hiraku_build_cache() {
    let dir = tempfile::tempdir().expect("fixture");
    let source = dir.path().join("assets");
    fs::create_dir_all(source.join("textures")).expect("source");
    // Minimal valid 1x1 RGBA PNG.
    const PNG_1X1: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f,
        0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8,
        0xcf, 0xc0, 0xf0, 0x1f, 0x00, 0x05, 0x00, 0x01, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0x00, 0x00,
        0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];
    fs::write(source.join("textures/dot.png"), PNG_1X1).expect("png");
    fs::write(
        source.join("textures/dot.texture.hson"),
        ".{ name: \"dot\", image: \"dot.png\" }",
    )
    .expect("manifest");
    fs::write(source.join("startup.hks"), "bg(\"dot\")").expect("script");
    let build_dir = dir.path().join("target/hiraku_build");
    for output_name in ["first.hdp", "second.hdp"] {
        let result = Command::new(env!("CARGO_BIN_EXE_hiraku-tools"))
            .current_dir(dir.path())
            .env("HIRAKU_BUILD_DIR", &build_dir)
            .args([
                "pack",
                "assets",
                output_name,
                "--uastc",
                "--compression",
                "none",
            ])
            .output()
            .expect("run uastc pack");
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    assert!(build_dir.join("uastc/v1").is_dir());
    let first = hiraku_hdp::Archive::open(dir.path().join("first.hdp")).expect("first");
    let second = hiraku_hdp::Archive::open(dir.path().join("second.hdp")).expect("second");
    let key = first
        .files()
        .find(|p| p.ends_with(".uastc.ktx2"))
        .expect("ktx2")
        .to_owned();
    assert_eq!(
        first.read_file(&key).expect("first ktx2"),
        second.read_file(&key).expect("second ktx2")
    );
}
