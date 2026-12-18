use std::{fs, process::Command};
use tempfile::TempDir;

fn project() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("assets")).unwrap();
    fs::write(dir.path().join("assets/startup.hks"), "let alice = 1\n").unwrap();
    dir
}

fn invoke(dir: &TempDir, args: &[&str], success: bool) -> String {
    let result = Command::new(env!("CARGO_BIN_EXE_hiraku-cli"))
        .current_dir(dir.path())
        .env("HIRAKU_BUILD_DIR", dir.path().join("build"))
        .env("HIRAKU_BUILD_PROGRESS", "off")
        .args(args)
        .output()
        .unwrap();
    assert_eq!(result.status.success(), success, "{args:?}: {result:?}");
    String::from_utf8(if success {
        result.stdout
    } else {
        result.stderr
    })
    .unwrap()
}

#[test]
fn split_round_trip_and_replace_with_single_relative_file() {
    let dir = project();
    let payload: Vec<u8> = (0..32).flat_map(|i| [i; 512]).collect();
    fs::write(dir.path().join("assets/payload.bin"), &payload).unwrap();
    let summary = invoke(
        &dir,
        &[
            "hdp",
            "pack",
            "assets",
            "main.hdp",
            "--compression",
            "none",
            "--chunk-size",
            "512",
            "--volume-size",
            "4096",
        ],
        true,
    );
    assert!(summary.starts_with("packed 3 files into ") && !summary.contains("(encrypted)"));
    assert!(dir.path().join("main.hdp.001").exists());
    let list = invoke(&dir, &["hdp", "list", "main.hdp"], true);
    assert!(list.contains("startup.hks\t"));
    assert!(list.contains(hiraku_hdp::dependencies::DEPENDENCY_MANIFEST));
    assert!(invoke(&dir, &["hdp", "verify", "main.hdp"], true).contains("verified 3 files"));
    invoke(&dir, &["hdp", "pack", "assets", "main.hdp"], true);
    assert!(!dir.path().join("main.hdp.001").exists());
    let archive = hiraku_hdp::Archive::open(dir.path().join("main.hdp")).unwrap();
    assert_eq!(archive.read_file("payload.bin").unwrap(), payload);
    assert_eq!(
        archive.read_file("startup.hks").unwrap(),
        b"let alice = 1\n"
    );
}

#[test]
fn encrypted_round_trip() {
    let dir = project();
    for (option, value) in [
        ("--passphrase", "sample"),
        ("--key", "ab".repeat(32).as_str()),
    ] {
        invoke(
            &dir,
            &["hdp", "pack", "assets", "out.hdp", option, value],
            true,
        );
        invoke(&dir, &["hdp", "verify", "out.hdp"], false);
        invoke(&dir, &["hdp", "list", "out.hdp", option, value], true);
        assert!(
            invoke(&dir, &["hdp", "verify", "out.hdp", option, value], true)
                .contains("(encrypted)")
        );
    }
}

#[test]
fn invalid_pack_does_not_create_output() {
    let dir = project();
    invoke(
        &dir,
        &["hdp", "pack", "assets", "bad.hdp", "--unknown"],
        false,
    );
    invoke(&dir, &["hdp", "pack", "assets", "assets/bad.hdp"], false);
    assert!(!dir.path().join("bad.hdp").exists());
    assert!(!dir.path().join("assets/bad.hdp").exists());
}

#[test]
fn formats_scripts_recursively() {
    let dir = project();
    for sub in ["nested", ".hidden", ".hiraku-editor-recovery", "target"] {
        let path = dir.path().join("assets").join(sub);
        fs::create_dir(&path).unwrap();
        fs::write(path.join("a.hks"), "let a=1").unwrap();
    }
    fs::write(dir.path().join("assets/data.hson"), ".{}").unwrap();
    fs::write(dir.path().join("other.hks"), "let b=2").unwrap();
    let check = ["fmt", "--check", "assets", "other.hks"];
    invoke(&dir, &check, false);
    invoke(&dir, &["fmt", "--write", "assets", "other.hks"], true);
    invoke(&dir, &check, true);
    assert_ne!(
        fs::read_to_string(dir.path().join("assets/nested/a.hks")).unwrap(),
        "let a=1"
    );
    for sub in [".hidden", ".hiraku-editor-recovery", "target"] {
        assert_eq!(
            fs::read_to_string(dir.path().join("assets").join(sub).join("a.hks")).unwrap(),
            "let a=1"
        );
    }
}

#[test]
fn localization_workflow() {
    let dir = project();
    fs::write(
        dir.path().join("assets/settings.hson"),
        r#".{localization: .{original: "zh-CN", languages: [
    .{id: "zh-CN", name: "简体中文"}, .{id: "en", name: "English"},
    ]}}"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("assets/startup.hks"),
        r##"narrate("#id[story.intro]你好")"##,
    )
    .unwrap();
    invoke(&dir, &["i18n", "export", "assets"], true);
    assert!(
        fs::read_to_string(dir.path().join("assets/localization.csv"))
            .unwrap()
            .contains("story.intro")
    );
    invoke(&dir, &["i18n", "refresh", "assets", "story.intro"], true);
    invoke(&dir, &["i18n", "check", "assets"], true);
}

#[test]
fn analyze_reports_scripts() {
    let dir = project();
    let summary = invoke(&dir, &["analyze", "assets"], true);
    assert!(
        summary.contains("1 scripts") && summary.contains("startup.hks: 0 images"),
        "{summary}"
    );
}

#[cfg(not(feature = "uastc"))]
#[test]
fn unavailable_encoder_is_reported() {
    let dir = project();
    assert!(
        invoke(
            &dir,
            &["hdp", "pack", "assets", "test.hdp", "--uastc"],
            false
        )
        .contains("uastc feature")
    );
}

#[cfg(feature = "uastc")]
#[test]
fn uastc_cache_reuse() {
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

    for name in ["first.hdp", "second.hdp"] {
        invoke(
            &dir,
            &[
                "hdp",
                "pack",
                "assets",
                name,
                "--uastc",
                "--cache-dir",
                "cache",
            ],
            true,
        );
    }
    assert!(
        dir.path()
            .join("cache/v1")
            .read_dir()
            .unwrap()
            .next()
            .is_some()
    );
    invoke(
        &dir,
        &[
            "hdp",
            "pack",
            "assets",
            "disabled.hdp",
            "--uastc",
            "--no-cache",
        ],
        true,
    );
    assert!(!dir.path().join("build/uastc").exists());
    invoke(
        &dir,
        &["hdp", "pack", "assets", "auto.hdp", "--uastc"],
        true,
    );
    assert!(dir.path().join("build/uastc/v1").is_dir());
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
