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
}

impl TextureCatalog {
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

    pub(crate) fn entries_with_rects(&self) -> Vec<(String, String, Option<[f32; 4]>)> {
        let Some(data) = self.0.as_ref() else {
            return Vec::new();
        };
        data.textures
            .iter()
            .map(|(id, def)| (id.clone(), def.path.clone(), def.rect))
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn image_paths(&self) -> impl Iterator<Item = &String> {
        self.0.iter().flat_map(|data| data.metadata.keys())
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
        let source = vfs.read_text(&descriptor_path)?;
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
                vfs.resolve_path(Some(&descriptor_path), image)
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
                },
                &descriptor_path,
            )?;
        }
        for (name, region) in texture.regions {
            let rect = match region {
                TextureRegionFile::Rect(rect) => rect,
                TextureRegionFile::Definition { rect } => rect,
            };
            insert_texture(
                &mut textures,
                name,
                TextureDefinition {
                    path: path.clone(),
                    rect: Some(rect.map(|value| value as f32)),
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
                    path: "textures/rules.png".into(), rect,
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
                        },
                    )
                })
                .collect(),
        })), Default::default());
        let screen = crate::script::ui::evaluate_ui_component_named_with_args(
            "memory://controls.ui.hks",
            r#"import ui.widgets.*
screen {
    slider(0.5, 0.0, 1.0).skin("track", "fill", "thumb").onChange { value: Float -> () }
    slider(0.5, 0.0, 1.0).vertical().skin(null, null, "thumb")
}"#,
            crate::script::ui::UiContext::default(), &textures, &crate::glossary::TermCatalog::default(), &[crate::state::StoredValue::Map(BTreeMap::new())],
        ).expect("skinned slider builds");
        let crate::ui::ScreenNode::Input(input) = &screen.children[0] else {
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
        let crate::ui::ScreenNode::Input(vertical) = &screen.children[1] else {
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
}
