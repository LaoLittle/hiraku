use std::collections::BTreeMap;

use bevy::prelude::*;
use hiraku_script::hson;
use serde::Deserialize;
use thiserror::Error;

use crate::vfs::{HdpVfs, VfsError};

pub(crate) mod artwork;
pub(crate) mod composite;
pub(crate) use artwork::ArtworkPlugin;
pub(crate) use composite::CompositeLayerFile;

/// Immutable artwork keeps its metadata, but transfers pixel ownership to the
/// renderer. Use the same settings for speculative and demand loads.
pub(crate) fn load_static_image(server: &AssetServer, path: impl Into<String>) -> Handle<Image> {
    server
        .load_builder()
        .with_settings(|settings: &mut bevy::image::ImageLoaderSettings| {
            settings.asset_usage = bevy::asset::RenderAssetUsages::RENDER_WORLD;
        })
        .load(path.into())
}

/// The second field is the active language's fallback chain (without the
/// original language); it selects declared per-language variants.
#[derive(Clone, Debug, Default, Resource)]
pub(crate) struct TextureCatalog(Option<std::sync::Arc<TextureCatalogData>>, std::sync::Arc<[Box<str>]>);

#[derive(Debug)]
struct TextureCatalogData {
    textures: BTreeMap<String, TextureDefinition>,
    metadata: BTreeMap<String, artwork::TextureMetadata>,
    /// base name → language → variant name (`variantOf` + `language`).
    variants: BTreeMap<String, BTreeMap<String, String>>,
}

#[derive(Clone, Debug)]
pub(crate) struct TextureDefinition {
    pub(crate) path: String,
    /// `[left, top, width, height]` source pixels, when this is a subtexture.
    pub(crate) rect: Option<[f32; 4]>,
    /// Originating `.texture.hson` descriptor path when indexed from a descriptor file (T6).
    pub(crate) descriptor_path: Option<String>,
}

impl TextureCatalog {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_none()
    }

    pub(crate) fn resolve(&self, name: &str) -> Option<&TextureDefinition> {
        let data = self.0.as_ref()?;
        crate::localization::variant(&data.variants, &self.1, name)
            .and_then(|variant| data.textures.get(variant))
            .or_else(|| data.textures.get(name))
    }

    /// Follow the active language; true when it changed.
    pub(crate) fn set_languages(&mut self, chain: &[&str]) -> bool {
        if self.1.iter().map(|id| &**id).eq(chain.iter().copied()) {
            return false;
        }
        self.1 = chain.iter().map(|id| Box::from(*id)).collect();
        true
    }

    pub(crate) fn entries(&self) -> Vec<(String, String)> {
        let Some(data) = self.0.as_ref() else {
            return Vec::new();
        };
        data.textures
            .iter()
            .map(|(id, def)| (id.clone(), def.path.clone()))
            .collect()
    }

    pub(crate) fn entries_with_details(
        &self,
    ) -> Vec<(String, String, Option<[f32; 4]>, Option<String>)> {
        let Some(data) = self.0.as_ref() else {
            return Vec::new();
        };
        data.textures
            .iter()
            .map(|(id, def)| {
                (
                    id.clone(),
                    def.path.clone(),
                    def.rect,
                    def.descriptor_path.clone(),
                )
            })
            .collect()
    }

    pub(crate) fn metadata_for_path(&self, path: &str) -> artwork::TextureMetadata {
        self.0
            .as_ref()
            .and_then(|data| data.metadata.get(path).copied())
            .unwrap_or_default()
            .canonical()
    }
}

/// Dissolve coverage is authored over the entire image, not an atlas region.
pub(crate) fn resolve_dissolve_mask(catalog: Option<&TextureCatalog>, name: &mut String) -> Result<(), String> {
    let definition = catalog.and_then(|catalog| catalog.resolve(name))
        .ok_or_else(|| format!("dissolve texture `{name}` is not defined"))?;
    if definition.rect.is_some() {
        return Err("dissolve masks must use a standalone texture".into());
    }
    name.clone_from(&definition.path);
    Ok(())
}


#[derive(Debug, Error)]
pub(crate) enum TextureCatalogError {
    #[error("failed to read texture data: {0}")]
    Read(#[from] VfsError),
    #[error("failed to load texture data `{path}`: {message}")]
    Data { path: String, message: String },
}

#[derive(Debug, Deserialize)]
pub(crate) struct TextureFile {
    #[serde(flatten)]
    pub(crate) metadata: artwork::TextureMetadata,
    #[serde(default)]
    pub(crate) name: Option<String>,
    #[serde(default)]
    pub(crate) image: Option<String>,
    #[serde(default)]
    pub(crate) size: Option<[u32; 2]>,
    #[serde(default)]
    pub(crate) layers: Option<Vec<CompositeLayerFile>>,
    #[serde(default)]
    pub(crate) regions: BTreeMap<String, TextureRegionFile>,
    /// This texture replaces `variant_of` while `language` is active.
    #[serde(default, rename = "variantOf")]
    pub(crate) variant_of: Option<String>,
    #[serde(default)]
    pub(crate) language: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub(crate) enum TextureRegionFile {
    Rect([f64; 4]),
    Definition { rect: [f64; 4] },
}

pub(crate) fn load_texture_catalog(vfs: &HdpVfs) -> Result<TextureCatalog, TextureCatalogError> {
    let directory = vfs.load_textures_dir_path()?;
    let mut descriptor_paths = match vfs.list_files_recursive(&directory) {
        Ok(paths) => paths,
        Err(VfsError::NotFound(_)) => return Ok(TextureCatalog::default()),
        Err(error) => return Err(error.into()),
    };
    descriptor_paths.retain(|path| path.ends_with(".texture.hson"));
    descriptor_paths.sort();

    let mut textures = BTreeMap::new();
    let mut metadata = BTreeMap::new();
    let mut variants = BTreeMap::new();
    for descriptor_path in descriptor_paths {
        let source = vfs
            .read_text_bounded(&descriptor_path, composite::MAX_DESCRIPTOR_BYTES)
            .map_err(|err| match err {
                VfsError::FileTooLarge { size, limit, .. } => TextureCatalogError::Data {
                    path: descriptor_path.clone(),
                    message: format!("descriptor byte length {size} exceeds maximum {limit}"),
                },
                other => TextureCatalogError::Read(other),
            })?;
        let texture: TextureFile =
            hson::from_str(&source).map_err(|error| TextureCatalogError::Data {
                path: descriptor_path.clone(),
                message: error.render_with_options(
                    &descriptor_path,
                    &source,
                    hiraku_script::RenderOptions::terminal(),
                ),
            })?;
        let invalid = |message: String| TextureCatalogError::Data { path: descriptor_path.clone(), message };
        let path = match (&texture.image, &texture.layers) {
            (Some(_), Some(_)) => {
                return Err(invalid(
                    "texture cannot define both `image` and `layers`".into(),
                ));
            }
            (Some(image), None) => {
                if texture.size.is_some() {
                    return Err(invalid(
                        "`size` is only supported on composite textures with `layers`".into(),
                    ));
                }
                let trimmed = image.trim();
                composite::validate_texture_image_reference(trimmed, None, false)
                    .map_err(invalid)?;
                let resolved = vfs.resolve_path(Some(&descriptor_path), trimmed);
                composite::validate_texture_image_reference(trimmed, Some(&resolved), true)
                    .map_err(invalid)?;
                resolved
            }
            (None, Some(layers)) => {
                composite::validate_composite_definition(texture.size, layers).map_err(invalid)?;
                descriptor_path.clone()
            }
            (None, None) => {
                return Err(invalid(
                    "texture must define either `image` or `layers`".into(),
                ));
            }
        };
        if let Some(previous) = metadata.insert(path.clone(), texture.metadata.canonical()) {
            if previous != texture.metadata.canonical() {
                return Err(TextureCatalogError::Data {
                    path: descriptor_path,
                    message: format!("conflicting texture metadata for `{path}`"),
                });
            }
        }
        match (texture.variant_of, texture.language, &texture.name) {
            (Some(base), Some(language), Some(name)) =>
                crate::localization::declare_variant(&mut variants, base, language, name.clone()).map_err(invalid)?,
            (None, None, _) => {}
            _ => return Err(invalid("a language variant needs `name`, `variantOf` and `language`".into())),
        }
        if let Some(name) = texture.name {
            insert_texture(
                &mut textures,
                name,
                TextureDefinition {
                    path: path.clone(),
                    rect: None,
                    descriptor_path: Some(descriptor_path.clone()),
                },
                &descriptor_path,
            )?;
        }
        for (name, region) in texture.regions {
            let raw_rect = match region {
                TextureRegionFile::Rect(rect) => rect,
                TextureRegionFile::Definition { rect } => rect,
            };
            let rect = validate_atlas_region_rect(&name, raw_rect).map_err(invalid)?;
            insert_texture(
                &mut textures,
                name,
                TextureDefinition {
                    path: path.clone(),
                    rect: Some(rect),
                    descriptor_path: Some(descriptor_path.clone()),
                },
                &descriptor_path,
            )?;
        }
    }
    if let Some(base) = variants.keys().find(|base| !textures.contains_key(*base)) {
        return Err(TextureCatalogError::Data { path: directory, message: format!("language variants replace undefined texture `{base}`") });
    }
    Ok(if textures.is_empty() && metadata.is_empty() {
        TextureCatalog::default()
    } else {
        TextureCatalog(Some(std::sync::Arc::new(TextureCatalogData { textures, metadata, variants })), Default::default())
    })
}

fn validate_atlas_region_rect(name: &str, rect: [f64; 4]) -> Result<[f32; 4], String> {
    let max = u32::MAX as f64;
    if rect.iter().any(|v| !v.is_finite() || *v < 0.0 || *v > max) {
        return Err(format!(
            "atlas region `{name}` rect {rect:?} must contain finite non-negative coordinates within u32 range"
        ));
    }
    let [x, y, w, h] = rect;
    let [xf, yf, wf, hf] = [x as f32, y as f32, w as f32, h as f32];
    if w <= 0.0 || h <= 0.0 || wf <= 0.0 || hf <= 0.0 {
        return Err(format!(
            "atlas region `{name}` rect {rect:?} width and height must be positive"
        ));
    }
    let x_end = x + w;
    let y_end = y + h;
    if !x_end.is_finite() || x_end > max || !y_end.is_finite() || y_end > max {
        return Err(format!(
            "atlas region `{name}` rect {rect:?} overflows u32 bounds"
        ));
    }
    Ok([xf, yf, wf, hf])
}

fn insert_texture(
    textures: &mut BTreeMap<String, TextureDefinition>,
    name: String,
    definition: TextureDefinition,
    descriptor_path: &str,
) -> Result<(), TextureCatalogError> {
    if textures.insert(name.clone(), definition).is_some() {
        return Err(TextureCatalogError::Data {
            path: descriptor_path.to_string(),
            message: format!("texture `{name}` is defined more than once"),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composition_mask_resolves_whole_images_but_rejects_missing_and_atlas_keys() {
        use crate::{scene::composition::CompositionCommand, script::animation::Easing};
        let catalog = TextureCatalog(Some(std::sync::Arc::new(TextureCatalogData {
            metadata: Default::default(), variants: Default::default(),
            textures: [("wipe", None), ("region", Some([0.0, 0.0, 1.0, 1.0]))]
                .into_iter().map(|(key, rect)| (key.into(), TextureDefinition {
                    path: "textures/rules.png".into(), rect, descriptor_path: None,
                })).collect(),
        })), Default::default());
        let reveal = |name: &str| CompositionCommand::Reveal {
            mask: Some(name.into()), softness: 0.1,
            duration: std::time::Duration::from_millis(500), easing: Easing::Linear,
        };
        let mut command = reveal("wipe");
        command.resolve_mask(Some(&catalog)).unwrap();
        assert!(matches!(command, CompositionCommand::Reveal { mask: Some(path), .. } if path == "textures/rules.png"));
        assert!(reveal("region").resolve_mask(Some(&catalog)).unwrap_err().contains("standalone"));
        assert!(reveal("missing").resolve_mask(Some(&catalog)).unwrap_err().contains("not defined"));
    }

    #[test]
    fn static_artwork_extraction_preserves_layout_metadata_without_cpu_pixels() {
        use bevy::{
            asset::RenderAssetUsages,
            render::{render_asset::RenderAsset, texture::GpuImage},
        };
        let mut image = Image::from_dynamic(
            image::DynamicImage::new_rgba8(16, 8),
            true,
            RenderAssetUsages::RENDER_WORLD,
        );
        let upload = GpuImage::take_gpu_data(&mut image, None).expect("extract static artwork");
        assert_eq!(
            upload.data.as_ref().expect("upload pixels").len(),
            16 * 8 * 4
        );
        assert!(image.data.is_none());
        assert_eq!(image.size(), UVec2::new(16, 8));
        assert_eq!(image.texture_descriptor, upload.texture_descriptor);
    }

    #[test]
    fn startup_reads_descriptors_without_an_asset_server_or_image_payload() {
        use hiraku_hdp::{Archive, PackOptions, PackageBuilder};
        use std::{path::PathBuf, sync::Arc};
        let mut package = PackageBuilder::new();
        package
            .add_file("settings.hson", br#".{ texturesDir: "textures" }"#)
            .expect("settings fixture");
        package
            .add_file(
                "textures/alice.texture.hson",
                br#".{
            image: "alice.png", regions: .{ "alice/face": (8, 16, 32, 48) }
        }"#,
            )
            .expect("descriptor fixture");
        // Intentionally omit alice.png. Merely indexing it must not request,
        // decode, or require the image to be present.
        let bytes = package
            .build(PackOptions::default())
            .expect("fixture package");
        let archive = Archive::from_bytes(Arc::<[u8]>::from(bytes.volumes[0].clone()))
            .expect("fixture archive");
        let store = crate::vfs::HdpArchiveStore::default();
        store
            .publish(Arc::new(archive), PathBuf::from("fixture.hdp"))
            .expect("publish fixture once");
        let vfs = HdpVfs::new_with_config_and_store(
            "unused",
            "hdp://fixture.hdp/settings.hson",
            "startup.hks",
            store,
        );
        let catalog = load_texture_catalog(&vfs).expect("descriptor catalog");
        let entry = catalog.resolve("alice/face").expect("descriptor registered");
        assert_eq!(entry.rect, Some([8.0, 16.0, 32.0, 48.0]));
        assert!(entry.path.ends_with("textures/alice.png"));
    }

    #[test]
    fn slider_skin_resolves_catalog_regions_without_image_loading() {
        let textures = TextureCatalog(Some(std::sync::Arc::new(TextureCatalogData {
            metadata: Default::default(), variants: Default::default(),
            textures: ["track", "fill", "thumb"]
                .into_iter()
                .map(|name| {
                    (
                        name.to_string(),
                        TextureDefinition {
                            path: "memory://controls.png".into(),
                            rect: Some([0.0, 0.0, 32.0, 16.0]),
                            descriptor_path: None,
                        },
                    )
                })
                .collect(),
        })), Default::default());
        let screen = crate::script::ui::evaluate_ui_component_named_with_args(
            "memory://controls.hks",
            r#"column {
    slider(0.5, 0.0, 1.0).skin("track", "fill", "thumb").onChange { value: Float -> () }
    slider(0.5, 0.0, 1.0).vertical().skin(null, null, "thumb")
}"#,
            crate::script::ui::UiContext::default(), &textures, &crate::glossary::TermCatalog::default(), &[crate::state::StoredValue::Map(BTreeMap::new())],
        ).expect("skinned slider builds");
        let crate::ui::ScreenNode::Input(input) = &screen.root_children()[0] else {
            panic!("expected slider")
        };
        let (Some(track), Some(fill), thumb) = input.slider_skin.as_ref().expect("skin retained") else {
            panic!("expected a complete skin")
        };
        assert!(
            [track, fill, thumb].iter()
                .all(|texture| texture.rect == Some([0.0, 0.0, 32.0, 16.0]))
        );
        assert!(input.on_change.is_some());
        let crate::ui::ScreenNode::Input(vertical) = &screen.root_children()[1] else {
            panic!("expected a vertical slider")
        };
        assert!(matches!(vertical.kind, crate::ui::InputKind::Slider { vertical: true, .. }));
        let (None, None, thumb_only) = vertical.slider_skin.as_ref().expect("thumb-only skin retained") else {
            panic!("null skin layers must stay absent")
        };
        assert_eq!(thumb_only.rect, thumb.rect);
    }

    #[test]
    fn story_background_effects_resolve_catalog_names() {
        let catalog = TextureCatalog(Some(std::sync::Arc::new(TextureCatalogData {
            metadata: Default::default(), variants: Default::default(),
            textures: BTreeMap::from([(
                "bg/016/001".to_string(),
                TextureDefinition {
                    path: "hdp://main.hdp/textures/backgrounds/Background_016_001.png".to_string(),
                    rect: None,
                    descriptor_path: None,
                },
            )]),
        })), Default::default());

        let command = crate::script::story::script_command_from_effect(
            crate::script::capabilities::StoryEffect::SetBackground {
                texture: "bg/016/001".to_string(),
                fade_in: None,
            },
            Some(&catalog),
        )
        .unwrap();
        assert!(matches!(
            command,
            crate::script::story::ScriptCommand::Stage(crate::script::story::StageCommand::SetBackground {
                path,
                ..
            })
                if path == "hdp://main.hdp/textures/backgrounds/Background_016_001.png"
        ));
    }

    #[test]
    fn t2_atlas_region_rect_validation_accepts_fractional_and_rejects_invalid_rects() {
        assert_eq!(
            validate_atlas_region_rect("ok", [8.0, 16.0, 32.0, 48.0]).unwrap(),
            [8.0, 16.0, 32.0, 48.0]
        );
        assert_eq!(
            validate_atlas_region_rect("frac", [0.5, 0.25, 10.5, 20.75]).unwrap(),
            [0.5, 0.25, 10.5, 20.75]
        );
        // Regression: Unity SpriteAtlas exported fractional coordinates (project_mano book-frame).
        assert_eq!(
            validate_atlas_region_rect(
                "ui/book/personoverlay",
                [3382.0, 789.01291, 697.0, 217.98709],
            )
            .unwrap(),
            [3382.0, 789.01291_f64 as f32, 697.0, 217.98709_f64 as f32]
        );
        for bad in [
            [0.0, 0.0, 1e12, 1e12],
            [0.0, 0.0, f64::INFINITY, 10.0],
            [0.0, 0.0, f64::NAN, 10.0],
            [-1.0, 0.0, 10.0, 10.0],
            [0.0, 0.0, 0.0, 10.0],
            [0.0, 0.0, -5.0, 10.0],
            [0.0, 0.0, 1e-300, 10.0],
            [u32::MAX as f64, 0.0, 10.0, 10.0],
            [u32::MAX as f64 - 0.5, 0.0, 1.0, 10.0],
        ] {
            assert!(
                validate_atlas_region_rect("bad", bad).is_err(),
                "expected invalid rect {bad:?} to be rejected"
            );
        }
    }

    #[test]
    fn catalog_loads_fractional_unity_sprite_atlas_region_rect() {
        use hiraku_hdp::{Archive, PackOptions, PackageBuilder};
        use std::{path::PathBuf, sync::Arc};
        let mut package = PackageBuilder::new();
        package
            .add_file("settings.hson", br#".{ texturesDir: "textures" }"#)
            .expect("settings fixture");
        package
            .add_file(
                "textures/book/book-frame.texture.hson",
                br#".{
                    "image": "book.png",
                    "regions": .{
                        "ui/book/personoverlay": (3382, 789.01291, 697, 217.98709)
                    }
                }"#,
            )
            .expect("descriptor fixture");
        let bytes = package.build(PackOptions::default()).expect("package");
        let archive =
            Archive::from_bytes(Arc::<[u8]>::from(bytes.volumes[0].clone())).expect("archive");
        let store = crate::vfs::HdpArchiveStore::default();
        store
            .publish(Arc::new(archive), PathBuf::from("fractional_atlas.hdp"))
            .expect("publish");
        let vfs = HdpVfs::new_with_config_and_store(
            "unused",
            "hdp://fractional_atlas.hdp/settings.hson",
            "startup.hks",
            store,
        );
        let catalog = load_texture_catalog(&vfs).expect("fractional atlas catalog loads");
        let entry = catalog
            .resolve("ui/book/personoverlay")
            .expect("region registered");
        assert_eq!(
            entry.rect,
            Some([3382.0, 789.01291_f64 as f32, 697.0, 217.98709_f64 as f32])
        );
    }

    #[test]
    fn t9_catalog_rejects_nested_texture_hson_in_single_image_alias() {
        use hiraku_hdp::{Archive, PackOptions, PackageBuilder};
        use std::{path::PathBuf, sync::Arc};

        let mut package = PackageBuilder::new();
        package
            .add_file("settings.hson", br#".{ texturesDir: "textures" }"#)
            .expect("settings fixture");
        package
            .add_file(
                "textures/inner.texture.hson",
                br#".{ name: "inner", image: "base.png" }"#,
            )
            .expect("inner descriptor");
        package
            .add_file(
                "textures/outer.texture.hson",
                br#".{ name: "outer", image: "inner.texture.hson" }"#,
            )
            .expect("outer nested alias");
        let bytes = package.build(PackOptions::default()).expect("package");
        let archive = Archive::from_bytes(Arc::<[u8]>::from(bytes.volumes[0].clone()))
            .expect("archive");
        let store = crate::vfs::HdpArchiveStore::default();
        store
            .publish(Arc::new(archive), PathBuf::from("nested_alias.hdp"))
            .expect("publish");
        let vfs = HdpVfs::new_with_config_and_store(
            "unused",
            "hdp://nested_alias.hdp/settings.hson",
            "startup.hks",
            store,
        );
        let err = load_texture_catalog(&vfs)
            .expect_err("single-image alias pointing to nested .texture.hson must be rejected");
        assert!(
            err.to_string().contains("nested `.texture.hson`"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn t9_catalog_rejects_labeled_nested_alias_and_trailing_hash_without_panicking() {
        use hiraku_hdp::{Archive, PackOptions, PackageBuilder};
        use std::{path::PathBuf, sync::Arc};

        let check_image = |image_expr: &str| {
            let mut package = PackageBuilder::new();
            package
                .add_file("settings.hson", br#".{ texturesDir: "textures" }"#)
                .unwrap();
            package
                .add_file(
                    "textures/bad.texture.hson",
                    format!(r#".{{ name: "bad", image: "{image_expr}" }}"#).as_bytes(),
                )
                .unwrap();
            let bytes = package.build(PackOptions::default()).unwrap();
            let archive =
                Archive::from_bytes(Arc::<[u8]>::from(bytes.volumes[0].clone())).unwrap();
            let store = crate::vfs::HdpArchiveStore::default();
            store
                .publish(Arc::new(archive), PathBuf::from("labeled.hdp"))
                .unwrap();
            let vfs = HdpVfs::new_with_config_and_store(
                "unused",
                "hdp://labeled.hdp/settings.hson",
                "startup.hks",
                store,
            );
            load_texture_catalog(&vfs)
        };

        let nested_labeled = check_image("inner.texture.hson#label")
            .expect_err("labeled nested .texture.hson alias must be rejected");
        assert!(
            nested_labeled.to_string().contains("nested `.texture.hson`"),
            "unexpected error: {nested_labeled}"
        );

        let trailing_hash = check_image("foo.png#")
            .expect_err("trailing `#` must fail fallibly instead of panicking");
        assert!(
            trailing_hash.to_string().contains("not a valid asset path")
                || trailing_hash.to_string().contains("#"),
            "unexpected error: {trailing_hash}"
        );

        let labeled_png = check_image("foo.png#sub")
            .expect_err("`#label` sub-asset alias must be rejected");
        assert!(
            labeled_png.to_string().contains("sub-asset label"),
            "unexpected error: {labeled_png}"
        );
    }

    #[test]
    fn t1_catalog_rejects_oversized_descriptor_before_reading_full_file() {
        let root =
            std::env::temp_dir().join(format!("hiraku-t1-cat-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("textures")).unwrap();
        let big = root.join("textures/huge.texture.hson");
        std::fs::File::create(&big)
            .unwrap()
            .set_len((composite::MAX_DESCRIPTOR_BYTES + 1) as u64)
            .unwrap();

        let vfs = HdpVfs::new_with_config(&root, "settings.hson", "startup.hks");
        let err = load_texture_catalog(&vfs)
            .expect_err("oversized descriptor must fail before reading into RAM");
        assert!(
            err.to_string().contains("exceeds maximum"),
            "unexpected error: {err}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn t4_catalog_rejects_symlinked_textures_dir_and_file_while_allowing_redirect() {
        use std::os::unix::fs::symlink;

        let root_dir_link =
            std::env::temp_dir().join(format!("hiraku-t4-cat-dir-{}", uuid::Uuid::new_v4()));
        let root_file_link =
            std::env::temp_dir().join(format!("hiraku-t4-cat-file-{}", uuid::Uuid::new_v4()));
        let outside =
            std::env::temp_dir().join(format!("hiraku-t4-cat-ext-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root_dir_link).unwrap();
        std::fs::create_dir_all(root_file_link.join("textures")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(
            outside.join("leak.texture.hson"),
            br#".{ name: "leak", image: "leak.png" }"#,
        )
        .unwrap();

        // 1. Symlinked textures/ directory pointing outside root is rejected.
        symlink(&outside, root_dir_link.join("textures")).unwrap();
        let vfs_dir = HdpVfs::new_with_config(&root_dir_link, "settings.hson", "startup.hks");
        assert!(
            load_texture_catalog(&vfs_dir).is_err(),
            "symlinked textures/ dir must be rejected by catalog indexing"
        );

        // 2. Symlinked descriptor file inside textures/ pointing outside root is rejected.
        symlink(
            outside.join("leak.texture.hson"),
            root_file_link.join("textures/leak.texture.hson"),
        )
        .unwrap();
        let vfs_file = HdpVfs::new_with_config(&root_file_link, "settings.hson", "startup.hks");
        assert!(
            load_texture_catalog(&vfs_file).is_err(),
            "symlinked descriptor file must be rejected by catalog indexing"
        );

        // 3. Explicit VfsOverlay redirect to an external descriptor still works.
        let root_ok =
            std::env::temp_dir().join(format!("hiraku-t4-cat-redir-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root_ok.join("textures")).unwrap();
        let mut overlay = crate::vfs::VfsOverlay::default();
        overlay.redirect_file(
            "textures/allowed.texture.hson",
            outside.join("leak.texture.hson"),
        );
        let vfs_ok = HdpVfs::new_with_config(&root_ok, "settings.hson", "startup.hks")
            .with_overlay(overlay);
        let cat = load_texture_catalog(&vfs_ok)
            .expect("explicit VfsOverlay redirect must remain allowed");
        let def = cat.resolve("leak").expect("redirected descriptor loaded");
        assert_eq!(
            def.descriptor_path.as_deref(),
            Some("textures/allowed.texture.hson")
        );

        let _ = std::fs::remove_dir_all(&root_dir_link);
        let _ = std::fs::remove_dir_all(&root_file_link);
        let _ = std::fs::remove_dir_all(&root_ok);
        let _ = std::fs::remove_dir_all(&outside);
    }
}
