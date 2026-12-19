use hiraku_tools::pack;

#[test]
fn output_must_be_outside_source() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("bad.hdp");
    assert!(pack::directory(dir.path(), &output, Default::default()).is_err());
    assert!(!output.exists());
}

#[cfg(feature = "uastc")]
#[test]
fn uastc_cache_reuse() {
    use std::fs;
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

    let cache = dir.path().join("cache");
    let build = |name: &str, mode| {
        pack::directory_with_cache(
            &source,
            &dir.path().join(name),
            pack::Options {
                archive: Default::default(),
                uastc: true,
                bytecode_bundle: None,
                ..Default::default()
            },
            mode,
        )
        .unwrap()
    };
    build("disabled.hdp", pack::CacheMode::Disabled);
    assert!(!cache.exists());
    build("first.hdp", pack::CacheMode::Dir(cache.clone()));
    let child =
        |path: &std::path::Path| fs::read_dir(path).unwrap().next().unwrap().unwrap().path();
    let entry = child(&child(&cache.join("v1")));
    let modified = entry.metadata().unwrap().modified().unwrap();
    build("second.hdp", pack::CacheMode::Dir(cache));
    assert_eq!(modified, entry.metadata().unwrap().modified().unwrap());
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

    let bundle =
        hiraku_engine::compile_project_bytecode_bundle(&source).expect("compile bytecode bundle");
    let bytecode_pkg = dir.path().join("bytecode.hdp");
    pack::directory_with_cache(
        &source,
        &bytecode_pkg,
        pack::Options {
            archive: Default::default(),
            uastc: true,
            bytecode_bundle: Some((hiraku_engine::BYTECODE_BUNDLE_PATH.to_string(), bundle)),
            ..Default::default()
        },
        pack::CacheMode::Disabled,
    )
    .expect("pack bytecode + uastc");
    let archive = hiraku_hdp::Archive::open(&bytecode_pkg).expect("open bytecode archive");
    assert!(archive.contains(hiraku_engine::BYTECODE_BUNDLE_PATH));
    assert!(archive.files().all(|p| !p.ends_with(".hks")));
    assert!(archive.files().any(|p| p.ends_with(".uastc.ktx2")));
}
