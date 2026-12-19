use super::*;
use bevy::image::CompressedImageFormats;
use hiraku_hdp::Archive;

#[test]
fn parallel_encoding_matches_serial_texture_bytes() {
    let pixels = [
        [32, 64, 96, 255].repeat(64),
        [96, 32, 64, 128].repeat(64),
        [64, 96, 32, 255].repeat(64),
    ];
    let mut parallel = Vec::new();
    super::parallel::ordered(
        pixels.len(),
        &[2, 2],
        |index, threads, _| encode_rgba_with_threads(&pixels[index], 8, 8, threads),
        |event| {
            if let super::parallel::Event::Ready(index, bytes) = event {
                assert_eq!(index, parallel.len());
                parallel.push(bytes);
            }
            Ok(())
        },
    )
    .expect("parallel encodes");
    for (pixels, encoded) in pixels.iter().zip(parallel) {
        assert_eq!(
            encoded,
            encode_rgba_with_threads(pixels, 8, 8, 1).expect("serial encode")
        );
        hiraku_uastc::decode(&encoded, CompressedImageFormats::NONE).expect("runtime decode");
    }
}

#[test]
fn asset_server_loads_uastc_with_standard_mask_settings() {
    use bevy::{
        asset::RenderAssetUsages,
        image::{ImageLoaderSettings, ImageSampler},
        prelude::*,
    };
    let temp = tempfile::tempdir().expect("temporary asset root");
    let bytes = encode_rgba(&[32, 64, 96, 255].repeat(64), 8, 8).expect("encode fixture");
    fs::write(temp.path().join("alice.uastc.ktx2"), bytes).expect("fixture texture");
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        AssetPlugin {
            file_path: temp.path().to_string_lossy().into_owned(),
            ..Default::default()
        },
    ))
    .init_asset::<Image>()
    .add_plugins(hiraku_uastc::UastcPlugin);
    app.finish();
    app.cleanup();
    let handle: Handle<Image> = app
        .world()
        .resource::<AssetServer>()
        .load_builder()
        .with_settings(|settings: &mut ImageLoaderSettings| {
            settings.is_srgb = false;
            settings.sampler = ImageSampler::nearest();
            settings.asset_usage = RenderAssetUsages::MAIN_WORLD;
        })
        .load("alice.uastc.ktx2");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        app.update();
        if let Some(image) = app.world().resource::<Assets<Image>>().get(&handle) {
            assert!(!image.texture_descriptor.format.is_srgb());
            assert_eq!(image.sampler, ImageSampler::nearest());
            assert_eq!(image.asset_usage, RenderAssetUsages::MAIN_WORLD);
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "asset loader did not deliver the UASTC image"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

#[test]
fn synthetic_uastc_roundtrips_through_pure_rust_runtime() {
    for (width, height) in [(8, 8), (7, 5)] {
        let pixels = [24, 96, 180, 128].repeat(width * height);
        let encoded =
            encode_rgba(&pixels, width as u32, height as u32).expect("encode synthetic RGBA");
        assert_eq!(
            &encoded[44..48],
            &[0; 4],
            "KTX2 must not use internal supercompression"
        );
        for formats in [
            CompressedImageFormats::NONE,
            CompressedImageFormats::BC,
            CompressedImageFormats::ASTC_LDR,
        ] {
            let image =
                hiraku_uastc::decode(&encoded, formats).expect("runtime transcodes encoder output");
            assert_eq!(image.width(), width as u32);
            assert_eq!(image.height(), height as u32);
            assert!(image.texture_descriptor.format.is_srgb());
            assert_eq!(
                image.texture_descriptor.format.block_dimensions(),
                if width == 8 && formats != CompressedImageFormats::NONE {
                    (4, 4)
                } else {
                    (1, 1)
                }
            );
            if formats == CompressedImageFormats::NONE {
                let decoded = image.data.expect("RGBA bytes");
                assert_eq!(decoded.len(), pixels.len());
                for (original, actual) in pixels.iter().zip(&decoded) {
                    assert!((*original as i16 - *actual as i16).abs() < 12);
                }
            }
        }
    }
    assert!(encode_rgba(&[0; 4], 0, 1).is_err());
    assert!(encode_rgba_with_threads(&[0; 4], 1, 1, 0).is_err());
    assert!(encode_rgba_with_threads(&[0; 4], 1, 1, 65).is_err());
    assert_eq!(UASTC_LEVEL, 3);
    assert!((1..=8).contains(&encoder_threads()));
}

#[test]
fn manifests_share_one_encoded_texture_and_unreferenced_images_are_excluded() {
    let temp = tempfile::tempdir().expect("test directory");
    let root = temp.path().join("source");
    fs::create_dir_all(root.join("textures/nested")).expect("fixture directories");
    let image = image::RgbaImage::from_pixel(8, 8, image::Rgba([20, 40, 60, 128]));
    image
        .save(root.join("textures/alice.png"))
        .expect("synthetic image");
    image
        .save(root.join("textures/bob.png"))
        .expect("unreferenced image");
    let first = b".{ name: \"alice\", image: \"alice.png\" }";
    fs::write(root.join("textures/alice.texture.hson"), first).expect("manifest");
    fs::write(
        root.join("textures/nested/face.texture.hson"),
        b".{ image: \"../alice.png\", regions: .{ face: (0, 0, 4, 4) } }",
    )
    .expect("alias manifest");
    fs::write(root.join("startup.hks"), b"bg(\"alice\")").expect("script");
    let output = temp.path().join("test.hdp");
    let mut events = Vec::new();
    let packed = pack_directory_with_progress(
        &root,
        &output,
        PackOptions {
            chunk_size: 64,
            max_volume_size: Some(4096),
            ..Default::default()
        },
        hiraku_hdp::dependencies::DependencyManifest {
            version: hiraku_hdp::dependencies::DEPENDENCY_VERSION,
            scripts: BTreeMap::from([("startup.hks".into(), ["textures/alice.png".into()].into())]),
            windows: BTreeMap::from([(
                "startup.hks".into(),
                hiraku_hdp::dependencies::ResourceGraph {
                    entry: Some(0),
                    functions: BTreeMap::new(),
                    nodes: vec![hiraku_hdp::dependencies::ResourceNode {
                        span: [0, 11],
                        images: ["textures/alice.png".into()].into(),
                        next: vec![],
                        calls: Default::default(),
                    }],
                },
            )]),
            exports: BTreeMap::new(),
            image_bytes: BTreeMap::from([("textures/alice.png".into(), 256)]),
            resident: Default::default(),
            conservative: BTreeMap::new(),
        },
        |event| events.push(event),
    )
    .expect("pack generated inputs");
    assert_eq!(events.first().expect("scan progress").phase, "scan");
    assert_eq!(events.last().expect("completed progress").phase, "done");
    assert_eq!(
        events
            .iter()
            .filter(|event| event.phase == "encode")
            .count(),
        1
    );
    let completed = events
        .iter()
        .find(|event| event.phase == "texture-done")
        .expect("texture completion");
    assert_eq!((completed.completed, completed.total), (1, 1));
    assert!(packed.volume_sizes.iter().all(|size| *size <= 4096));
    let archive = Archive::open(&output).expect("open package");
    let names = archive.files().collect::<Vec<_>>();
    let encoded = names
        .iter()
        .filter(|name| name.ends_with(".uastc.ktx2"))
        .collect::<Vec<_>>();
    assert_eq!(encoded.len(), 1);
    let dependencies: hiraku_hdp::dependencies::DependencyManifest = hiraku_script::bhson::from_slice(
        &archive
            .read_file(hiraku_hdp::dependencies::DEPENDENCY_MANIFEST)
            .expect("dependency manifest"),
    )
    .expect("dependency schema");
    assert_eq!(
        dependencies.scripts["startup.hks"],
        std::collections::BTreeSet::from([(*encoded[0]).to_owned()])
    );
    assert_eq!(dependencies.image_bytes[*encoded[0]], 8 * 8 * 4);
    assert!(
        dependencies.windows["startup.hks"]
            .nodes
            .iter()
            .any(|node| node.images.contains(*encoded[0]))
    );
    assert!(
        dependencies
            .windows
            .values()
            .flat_map(|g| &g.nodes)
            .all(|node| node.images.iter().all(|path| path.ends_with(".uastc.ktx2")))
    );
    assert!(!names.iter().any(|name| name.ends_with(".png")));
    assert_eq!(
        archive.read_file("startup.hks").expect("script retained"),
        b"bg(\"alice\")"
    );
    for manifest in [
        "textures/alice.texture.hson",
        "textures/nested/face.texture.hson",
    ] {
        let value: HsonValue =
            hson::from_slice(&archive.read_file(manifest).expect("packed manifest"))
                .expect("rewritten HSON");
        let HsonValue::String(path) = &value.as_map().expect("map")["image"] else {
            panic!("image string")
        };
        assert!(path.ends_with(*encoded[0]));
    }
    assert_eq!(
        fs::read(root.join("textures/alice.texture.hson")).expect("source retained"),
        first
    );
    hiraku_uastc::decode(
        &archive.read_file(encoded[0]).expect("texture bytes"),
        CompressedImageFormats::NONE,
    )
    .expect("packaged texture decodes");
}

fn empty_manifest() -> hiraku_hdp::dependencies::DependencyManifest {
    hiraku_hdp::dependencies::DependencyManifest {
        version: hiraku_hdp::dependencies::DEPENDENCY_VERSION,
        scripts: BTreeMap::new(),
        windows: BTreeMap::new(),
        exports: BTreeMap::new(),
        image_bytes: BTreeMap::new(),
        resident: Default::default(),
        conservative: BTreeMap::new(),
    }
}

#[test]
fn uastc_cache_reuses_encoded_textures_invalidates_on_change_and_recovers_corrupt_entries() {
    let temp = tempfile::tempdir().expect("test directory");
    let root = temp.path().join("source");
    let cache = temp.path().join("target/hiraku_build/uastc");
    fs::create_dir_all(root.join("textures")).expect("fixture directories");
    let save_solid = |rgba: [u8; 4]| {
        image::RgbaImage::from_pixel(8, 8, image::Rgba(rgba))
            .save(root.join("textures/alice.png"))
            .expect("synthetic image");
    };
    save_solid([20, 40, 60, 255]);
    fs::write(
        root.join("textures/alice.texture.hson"),
        b".{ name: \"alice\", image: \"alice.png\" }",
    )
    .expect("manifest");
    fs::write(root.join("startup.hks"), b"bg(\"alice\")").expect("script");

    let run_pack = |name: &str| {
        let output = temp.path().join(name);
        let mut events = Vec::new();
        pack_directory_cached_with_progress(
            &root,
            &output,
            PackOptions::default(),
            empty_manifest(),
            Some(&cache),
            |event| events.push(event),
        )
        .expect("cached pack succeeds");
        let archive = Archive::open(&output).expect("open archive");
        let key = archive
            .files()
            .find(|path| path.ends_with(".uastc.ktx2"))
            .expect("encoded texture")
            .to_owned();
        let bytes = archive.read_file(&key).expect("texture payload");
        (events, bytes)
    };

    // 1. Cold build: encodes and stores into cache.
    let (first_events, first_bytes) = run_pack("first.hdp");
    assert_eq!(
        first_events.iter().filter(|e| e.phase == "encode").count(),
        1
    );
    assert_eq!(
        first_events.iter().filter(|e| e.phase == "cache-hit").count(),
        0
    );
    assert!(
        first_events
            .last()
            .expect("done event")
            .detail
            .contains("0 cached, 1 encoded")
    );

    // 2. Warm build: hits cache without re-encoding and produces identical KTX2 bytes.
    let (second_events, second_bytes) = run_pack("second.hdp");
    assert_eq!(
        second_events.iter().filter(|e| e.phase == "encode").count(),
        0
    );
    assert_eq!(
        second_events
            .iter()
            .filter(|e| e.phase == "cache-hit")
            .count(),
        1
    );
    assert!(
        second_events
            .last()
            .expect("done event")
            .detail
            .contains("1 cached, 0 encoded")
    );
    assert_eq!(first_bytes, second_bytes);

    // 3. Corrupt cache file: self-heals by re-encoding and replacing atomically.
    let mut cached_files = Vec::new();
    collect(&cache, &cache, &mut cached_files).expect("list cache");
    assert_eq!(cached_files.len(), 1);
    let cached_entry = cache.join(&cached_files[0]);
    fs::write(&cached_entry, b"corrupted").expect("corrupt cache entry");
    let (repaired_events, repaired_bytes) = run_pack("repaired.hdp");
    assert_eq!(
        repaired_events
            .iter()
            .filter(|e| e.phase == "encode")
            .count(),
        1
    );
    assert_eq!(
        repaired_events
            .iter()
            .filter(|e| e.phase == "cache-hit")
            .count(),
        0
    );
    assert_eq!(repaired_bytes, first_bytes);

    // 4. Modified source image: content hash changes, invalidating old entry.
    save_solid([200, 100, 40, 255]);
    let (updated_events, updated_bytes) = run_pack("updated.hdp");
    assert_eq!(
        updated_events
            .iter()
            .filter(|e| e.phase == "encode")
            .count(),
        1
    );
    assert_eq!(
        updated_events
            .iter()
            .filter(|e| e.phase == "cache-hit")
            .count(),
        0
    );
    assert_ne!(updated_bytes, first_bytes);
    hiraku_uastc::decode(&updated_bytes, CompressedImageFormats::NONE)
        .expect("updated cached texture decodes");
}

#[test]
fn uastc_cache_rejects_cache_directory_inside_source() {
    let temp = tempfile::tempdir().expect("test directory");
    let root = temp.path().join("source");
    fs::create_dir_all(&root).expect("source");
    let result = pack_directory_cached_with_progress(
        &root,
        temp.path().join("out.hdp"),
        PackOptions::default(),
        empty_manifest(),
        Some(&root.join("cache")),
        |_| {},
    );
    assert!(result.is_err());
    assert!(!root.join("cache").exists());
}

#[test]
fn uastc_pack_deduplicates_identical_textures_across_different_paths() {
    let temp = tempfile::tempdir().expect("test directory");
    let root = temp.path().join("source");
    fs::create_dir_all(root.join("textures/a")).expect("dir a");
    fs::create_dir_all(root.join("textures/b")).expect("dir b");
    let image = image::RgbaImage::from_pixel(8, 8, image::Rgba([45, 90, 135, 255]));
    image.save(root.join("textures/a/first.png")).expect("first");
    image.save(root.join("textures/b/copy.png")).expect("copy");
    fs::write(
        root.join("textures/a/first.texture.hson"),
        b".{ name: \"first\", image: \"first.png\" }",
    )
    .expect("first manifest");
    fs::write(
        root.join("textures/b/copy.texture.hson"),
        b".{ name: \"copy\", image: \"copy.png\" }",
    )
    .expect("copy manifest");
    fs::write(root.join("startup.hks"), b"bg(\"first\")\nbg(\"copy\")").expect("script");

    let output = temp.path().join("dedup.hdp");
    let mut events = Vec::new();
    pack_directory_with_progress(
        &root,
        &output,
        PackOptions::default(),
        hiraku_hdp::dependencies::DependencyManifest {
            version: hiraku_hdp::dependencies::DEPENDENCY_VERSION,
            scripts: BTreeMap::from([(
                "startup.hks".into(),
                ["textures/a/first.png".into(), "textures/b/copy.png".into()].into(),
            )]),
            windows: BTreeMap::new(),
            exports: BTreeMap::new(),
            image_bytes: BTreeMap::from([
                ("textures/a/first.png".into(), 256),
                ("textures/b/copy.png".into(), 256),
            ]),
            resident: Default::default(),
            conservative: BTreeMap::new(),
        },
        |event| events.push(event),
    )
    .expect("deduplicated pack succeeds");

    assert_eq!(events.iter().filter(|e| e.phase == "encode").count(), 1);
    let archive = Archive::open(&output).expect("open archive");
    let encoded: Vec<_> = archive
        .files()
        .filter(|name| name.ends_with(".uastc.ktx2"))
        .collect();
    assert_eq!(encoded.len(), 1, "identical textures must be stored once");
    let read_image_field = |manifest_path: &str| {
        let value: HsonValue =
            hson::from_slice(&archive.read_file(manifest_path).expect("manifest")).expect("hson");
        let HsonValue::String(path) = &value.as_map().expect("map")["image"] else {
            panic!("image field")
        };
        path.clone()
    };
    assert_eq!(
        read_image_field("textures/a/first.texture.hson"),
        format!("../../{}", encoded[0])
    );
    assert_eq!(
        read_image_field("textures/b/copy.texture.hson"),
        format!("../../{}", encoded[0])
    );
    let deps: hiraku_hdp::dependencies::DependencyManifest = hiraku_script::bhson::from_slice(
        &archive
            .read_file(hiraku_hdp::dependencies::DEPENDENCY_MANIFEST)
            .expect("manifest"),
    )
    .expect("deps");
    assert_eq!(
        deps.scripts["startup.hks"],
        std::collections::BTreeSet::from([encoded[0].to_owned()])
    );
}

#[test]
fn uastc_packer_encodes_and_deduplicates_composite_texture_layers() {
    let temp = tempfile::tempdir().expect("test directory");
    let root = temp.path().join("project");
    fs::create_dir_all(root.join("textures/cg")).unwrap();
    image::RgbaImage::from_pixel(8, 8, image::Rgba([100, 120, 140, 255]))
        .save(root.join("textures/cg/base.png"))
        .unwrap();
    image::RgbaImage::from_pixel(4, 4, image::Rgba([220, 80, 90, 255]))
        .save(root.join("textures/cg/smile.png"))
        .unwrap();
    image::RgbaImage::from_pixel(4, 4, image::Rgba([80, 140, 230, 255]))
        .save(root.join("textures/cg/cry.png"))
        .unwrap();
    fs::write(
        root.join("textures/cg/ev01_smile.texture.hson"),
        r#".{
            name: "cg/ev01_smile",
            layers: [
                .{ image: "base.png" },
                .{ image: "smile.png", offset: (2, 1) },
            ],
        }"#,
    )
    .unwrap();
    fs::write(
        root.join("textures/cg/ev01_cry.texture.hson"),
        r#".{
            name: "cg/ev01_cry",
            layers: [
                .{ image: "base.png" },
                .{ image: "cry.png", offset: (2, 1) },
            ],
        }"#,
    )
    .unwrap();
    fs::write(
        root.join("settings.hson"),
        r#".{ texturesDir: "textures", startup: "startup.hks" }"#,
    )
    .unwrap();
    fs::write(
        root.join("startup.hks"),
        "bg(\"cg/ev01_smile\")\nbg(\"cg/ev01_cry\")\n",
    )
    .unwrap();

    let output = temp.path().join("out.hdp");
    pack_directory_with_progress(
        &root,
        &output,
        PackOptions::default(),
        hiraku_hdp::dependencies::DependencyManifest {
            version: hiraku_hdp::dependencies::DEPENDENCY_VERSION,
            scripts: BTreeMap::from([(
                "startup.hks".into(),
                [
                    "textures/cg/ev01_smile.texture.hson".into(),
                    "textures/cg/ev01_cry.texture.hson".into(),
                ]
                .into(),
            )]),
            windows: BTreeMap::new(),
            exports: BTreeMap::new(),
            image_bytes: BTreeMap::new(),
            resident: Default::default(),
            conservative: BTreeMap::new(),
        },
        |_| {},
    )
    .expect("pack composite uastc");
    let archive = Archive::open(&output).expect("open composite archive");
    let encoded: Vec<_> = archive
        .files()
        .filter(|name| name.ends_with(".uastc.ktx2"))
        .collect();
    // Shared base.png is encoded once + smile.png + cry.png = 3 unique UASTC blobs.
    assert_eq!(encoded.len(), 3, "encoded files: {encoded:?}");

    let read_layer_images = |manifest: &str| -> Vec<String> {
        let value: HsonValue =
            hson::from_slice(&archive.read_file(manifest).expect("manifest")).expect("hson");
        let layers = value
            .as_map()
            .and_then(|m| m.get("layers"))
            .and_then(|l| l.as_array())
            .expect("layers array");
        layers
            .iter()
            .map(|layer| {
                layer
                    .as_map()
                    .and_then(|m| m.get("image"))
                    .and_then(|v| v.as_str())
                    .expect("layer image")
                    .to_string()
            })
            .collect()
    };
    let smile_layers = read_layer_images("textures/cg/ev01_smile.texture.hson");
    let cry_layers = read_layer_images("textures/cg/ev01_cry.texture.hson");
    assert_eq!(smile_layers.len(), 2);
    assert_eq!(cry_layers.len(), 2);
    assert!(smile_layers.iter().all(|p| p.ends_with(".uastc.ktx2")));
    assert!(cry_layers.iter().all(|p| p.ends_with(".uastc.ktx2")));
    // Both composite variants share the exact same deduplicated base layer blob.
    assert_eq!(smile_layers[0], cry_layers[0]);
    assert_ne!(smile_layers[1], cry_layers[1]);
}

#[test]
fn uastc_pack_preserves_settings_icon_verbatim() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("src");
    fs::create_dir_all(&root).unwrap();
    let icon_path = root.join("icon.png");
    image::RgbaImage::from_pixel(8, 8, image::Rgba([220, 40, 120, 255]))
        .save(&icon_path)
        .unwrap();
    let expected_icon = fs::read(&icon_path).unwrap();
    fs::write(
        root.join("settings.hson"),
        r#".{ name: "Icon Test", icon: "icon.png", startup: "startup.hks" }"#,
    )
    .unwrap();
    fs::write(root.join("startup.hks"), "").unwrap();

    let output = temp.path().join("out.hdp");
    pack_directory_with_progress(
        &root,
        &output,
        PackOptions::default(),
        hiraku_hdp::dependencies::DependencyManifest {
            version: hiraku_hdp::dependencies::DEPENDENCY_VERSION,
            scripts: BTreeMap::new(),
            windows: BTreeMap::new(),
            exports: BTreeMap::new(),
            image_bytes: BTreeMap::new(),
            resident: Default::default(),
            conservative: BTreeMap::new(),
        },
        |_| {},
    )
    .expect("pack with launcher icon");
    let archive = Archive::open(&output).expect("open archive");
    assert_eq!(
        archive.read_file("icon.png").expect("icon.png must be packaged"),
        expected_icon
    );
}

#[test]
fn uastc_options_support_levels_rdo_and_distinct_cache_keys() {
    let mut rgba = Vec::with_capacity(8 * 8 * 4);
    for y in 0..8u8 {
        for x in 0..8u8 {
            rgba.extend_from_slice(&[x * 32, y * 32, 128, 255]);
        }
    }
    let fast = encode_rgba_with_options(
        &rgba,
        8,
        8,
        1,
        UastcEncodeOptions {
            level: 1,
            rdo: false,
        },
    )
    .expect("fast level 1 encode");
    let balanced = encode_rgba_with_options(
        &rgba,
        8,
        8,
        1,
        UastcEncodeOptions {
            level: 2,
            rdo: false,
        },
    )
    .expect("balanced level 2 encode");
    let quality_rdo = encode_rgba_with_options(
        &rgba,
        8,
        8,
        1,
        UastcEncodeOptions {
            level: 3,
            rdo: true,
        },
    )
    .expect("quality level 3 + RDO encode");

    for ktx in [&fast, &balanced, &quality_rdo] {
        assert_eq!(&ktx[..12], b"\xabKTX 20\xbb\r\n\x1a\n");
        assert_eq!(ktx.len(), 160 + 2 * 2 * 16);
    }

    let temp = tempfile::tempdir().expect("tempdir");
    let src = temp.path().join("src");
    fs::create_dir_all(&src).unwrap();
    let cache = cache::UastcCache::open(&temp.path().join("cache"), &src).unwrap();
    let k_fast = cache.key_for_content_hash_with_options(
        "abc",
        UastcEncodeOptions {
            level: 1,
            rdo: false,
        },
    );
    let k_balanced = cache.key_for_content_hash_with_options(
        "abc",
        UastcEncodeOptions {
            level: 2,
            rdo: false,
        },
    );
    let k_quality = cache.key_for_content_hash_with_options(
        "abc",
        UastcEncodeOptions {
            level: 3,
            rdo: false,
        },
    );
    let k_quality_rdo = cache.key_for_content_hash_with_options(
        "abc",
        UastcEncodeOptions {
            level: 3,
            rdo: true,
        },
    );
    assert_eq!(k_quality, cache.key_for_content_hash("abc"));
    assert_ne!(k_fast, k_balanced);
    assert_ne!(k_balanced, k_quality);
    assert_ne!(k_quality, k_quality_rdo);
}
