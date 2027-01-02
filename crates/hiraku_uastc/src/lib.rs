//! Pure-Rust runtime UASTC transcoding. No encoder or native C++ dependency.
use basisu::{DecodeFlags, SourceFormat, TargetFormat, Transcoder};
use bevy::{
    asset::{AssetLoader, LoadContext, RenderAssetUsages, io::Reader},
    image::{CompressedImageFormatSupport, CompressedImageFormats, ImageLoaderSettings},
    prelude::*,
    render::render_resource::{AstcBlock, AstcChannel, Extent3d, TextureDimension, TextureFormat},
};

pub struct UastcPlugin;
impl Plugin for UastcPlugin {
    fn build(&self, _app: &mut App) {}
    fn finish(&self, app: &mut App) {
        let formats = app
            .world()
            .get_resource::<CompressedImageFormatSupport>()
            .map_or(CompressedImageFormats::NONE, |support| support.0);
        app.register_asset_loader(UastcLoader { formats });
    }
}

#[derive(TypePath)]
struct UastcLoader {
    formats: CompressedImageFormats,
}

#[derive(Debug, thiserror::Error)]
pub enum UastcError {
    #[error("failed to read UASTC texture: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid UASTC KTX2 texture: {0}")]
    Invalid(String),
}
impl AssetLoader for UastcLoader {
    type Asset = Image;
    type Settings = ImageLoaderSettings;
    type Error = UastcError;
    async fn load(
        &self,
        reader: &mut dyn Reader,
        settings: &ImageLoaderSettings,
        _: &mut LoadContext<'_>,
    ) -> Result<Image, UastcError> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await?;
        decode_with_settings(&bytes, self.formats, settings)
    }
    fn extensions(&self) -> &[&str] {
        &["uastc.ktx2"]
    }
}

/// Shared decoding path for GPU images and CPU-only atlas sources. Pass
/// `CompressedImageFormats::NONE` when consumers require unpacked RGBA pixels.
pub fn decode_with_settings(
    bytes: &[u8],
    formats: CompressedImageFormats,
    settings: &ImageLoaderSettings,
) -> Result<Image, UastcError> {
    apply_settings(decode(bytes, formats)?, settings)
}

fn apply_settings(mut image: Image, settings: &ImageLoaderSettings) -> Result<Image, UastcError> {
    // Curtain/dissolve masks explicitly request linear sampling even when the
    // packaged texture DFD describes sRGB artwork. Do not gamma-convert bytes:
    // select the linear view of the same encoded blocks.
    if !settings.is_srgb {
        image.texture_descriptor.format = image.texture_descriptor.format.remove_srgb_suffix();
    }
    if let Some(format) = settings.texture_format {
        if format.remove_srgb_suffix() != image.texture_descriptor.format.remove_srgb_suffix() {
            return Err(UastcError::Invalid(
                "texture_format override must preserve the transcoded block layout".into(),
            ));
        }
        image.texture_descriptor.format = format;
    }
    if settings.array_layout.is_some() {
        return Err(UastcError::Invalid(
            "array_layout is not supported for UASTC textures".into(),
        ));
    }
    image.sampler = settings.sampler.clone();
    image.asset_usage = settings.asset_usage;
    Ok(image)
}

/// Transcode ONLY the base mip level (level 0) of a 2D UASTC KTX2 texture to unpacked RGBA8,
/// validating container metadata and dimensions against `max_dimension` and `max_pixels` BEFORE
/// instantiating or invoking the transcode pass.
pub fn decode_uastc_ktx2_base_mip(
    bytes: &[u8],
    max_dimension: u32,
    max_pixels: u64,
) -> Result<Image, UastcError> {
    let invalid = |error: basisu::Error| UastcError::Invalid(format!("{error:?}"));
    if bytes.len() < 80 || !bytes.starts_with(b"\xabKTX 20\xbb\r\n\x1a\n") {
        return Err(UastcError::Invalid("expected KTX2 container".into()));
    }
    let hdr_width = u32::from_le_bytes(bytes[20..24].try_into().expect("4 bytes"));
    let hdr_height = u32::from_le_bytes(bytes[24..28].try_into().expect("4 bytes"));
    let hdr_depth = u32::from_le_bytes(bytes[28..32].try_into().expect("4 bytes"));
    let hdr_layers = u32::from_le_bytes(bytes[32..36].try_into().expect("4 bytes"));
    let hdr_faces = u32::from_le_bytes(bytes[36..40].try_into().expect("4 bytes"));
    if hdr_depth > 1 || hdr_layers > 1 || hdr_faces != 1 {
        return Err(UastcError::Invalid(
            "only single-layer 2D UASTC LDR textures are supported".into(),
        ));
    }
    validate_uastc_dimensions(hdr_width, hdr_height, max_dimension, max_pixels)?;

    let texture = Transcoder::new(bytes).map_err(invalid)?;
    if texture.source_format() != SourceFormat::UastcLdr
        || texture.layer_count() > 1
        || texture.face_count() != 1
        || texture.is_video()
        || texture.level_count() == 0
    {
        return Err(UastcError::Invalid(
            "only single-layer 2D UASTC LDR textures are supported".into(),
        ));
    }
    let (width, height) = texture.base_dimensions();
    let expected_bytes = validate_uastc_dimensions(width, height, max_dimension, max_pixels)?;
    let srgb = ktx2_dfd_is_srgb(bytes);
    let format = if srgb {
        TextureFormat::Rgba8UnormSrgb
    } else {
        TextureFormat::Rgba8Unorm
    };
    let data = texture
        .transcode(0, TargetFormat::Rgba32, DecodeFlags::NONE)
        .map_err(invalid)?;
    if data.len() != expected_bytes {
        return Err(UastcError::Invalid(format!(
            "transcoded base mip byte length {} does not match expected {expected_bytes}",
            data.len()
        )));
    }
    let mut image = Image::new_uninit(
        Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        format,
        RenderAssetUsages::default(),
    );
    image.texture_descriptor.mip_level_count = 1;
    image.data = Some(data);
    Ok(image)
}

fn validate_uastc_dimensions(
    width: u32,
    height: u32,
    max_dimension: u32,
    max_pixels: u64,
) -> Result<usize, UastcError> {
    let limit_dim = max_dimension.min(16384);
    if width == 0 || height == 0 || width > limit_dim || height > limit_dim {
        return Err(UastcError::Invalid(format!(
            "texture dimensions {width}x{height} exceed limit {limit_dim}"
        )));
    }
    let pixels = u64::from(width)
        .checked_mul(u64::from(height))
        .ok_or_else(|| UastcError::Invalid("texture pixel count overflow".into()))?;
    if pixels > max_pixels {
        return Err(UastcError::Invalid(format!(
            "texture dimensions {width}x{height} ({pixels} px) exceed pixel limit {max_pixels}"
        )));
    }
    usize::try_from(pixels)
        .ok()
        .and_then(|p| p.checked_mul(4))
        .ok_or_else(|| UastcError::Invalid("texture RGBA8 byte size overflow".into()))
}

fn ktx2_dfd_is_srgb(bytes: &[u8]) -> bool {
    bytes
        .get(48..52)
        .and_then(|offset| <[u8; 4]>::try_from(offset).ok())
        .and_then(|offset| bytes.get(u32::from_le_bytes(offset) as usize + 14))
        .copied()
        == Some(2)
}

/// Transcode a 2D texture to a format supported by the device.
pub fn decode(bytes: &[u8], formats: CompressedImageFormats) -> Result<Image, UastcError> {
    let invalid = |error: basisu::Error| UastcError::Invalid(format!("{error:?}"));
    if !bytes.starts_with(b"\xabKTX 20\xbb\r\n\x1a\n") {
        return Err(UastcError::Invalid("expected KTX2 container".into()));
    }
    let texture = Transcoder::new(bytes).map_err(invalid)?;
    if texture.source_format() != SourceFormat::UastcLdr
        || texture.layer_count() > 1
        || texture.face_count() != 1
        || texture.is_video()
    {
        return Err(UastcError::Invalid(
            "only single-layer 2D UASTC LDR textures are supported".into(),
        ));
    }
    let (width, height) = texture.base_dimensions();
    if width == 0 || height == 0 || width > 16384 || height > 16384 {
        return Err(UastcError::Invalid(
            "texture dimensions exceed 16384".into(),
        ));
    }
    let srgb = ktx2_dfd_is_srgb(bytes);
    let aligned = width % 4 == 0 && height % 4 == 0;
    let (target, format) = if aligned && formats.contains(CompressedImageFormats::ASTC_LDR) {
        (
            TargetFormat::Astc4x4Rgba,
            TextureFormat::Astc {
                block: AstcBlock::B4x4,
                channel: if srgb {
                    AstcChannel::UnormSrgb
                } else {
                    AstcChannel::Unorm
                },
            },
        )
    } else if aligned && formats.contains(CompressedImageFormats::BC) {
        (
            TargetFormat::Bc7Rgba,
            if srgb {
                TextureFormat::Bc7RgbaUnormSrgb
            } else {
                TextureFormat::Bc7RgbaUnorm
            },
        )
    } else {
        (
            TargetFormat::Rgba32,
            if srgb {
                TextureFormat::Rgba8UnormSrgb
            } else {
                TextureFormat::Rgba8Unorm
            },
        )
    };
    let mut data = Vec::new();
    for level in 0..texture.level_count() {
        data.extend(
            texture
                .transcode(level, target, DecodeFlags::NONE)
                .map_err(invalid)?,
        );
    }
    let mut image = Image::new_uninit(
        Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        format,
        RenderAssetUsages::default(),
    );
    image.texture_descriptor.mip_level_count = texture.level_count();
    image.data = Some(data);
    Ok(image)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn loader_accepts_standard_image_settings_and_preserves_block_layout() {
        fn standard_settings<T: AssetLoader<Settings = ImageLoaderSettings>>() {}
        standard_settings::<UastcLoader>();
        for format in [
            TextureFormat::Rgba8UnormSrgb,
            TextureFormat::Bc7RgbaUnormSrgb,
            TextureFormat::Astc {
                block: AstcBlock::B4x4,
                channel: AstcChannel::UnormSrgb,
            },
        ] {
            let image = Image::new_uninit(
                Extent3d {
                    width: 8,
                    height: 8,
                    depth_or_array_layers: 1,
                },
                TextureDimension::D2,
                format,
                RenderAssetUsages::default(),
            );
            let settings = ImageLoaderSettings {
                is_srgb: false,
                sampler: bevy::image::ImageSampler::nearest(),
                asset_usage: RenderAssetUsages::RENDER_WORLD,
                ..Default::default()
            };
            let linear = apply_settings(image.clone(), &settings).expect("mask settings");
            assert_eq!(
                linear.texture_descriptor.format,
                format.remove_srgb_suffix()
            );
            assert_eq!(linear.sampler, settings.sampler);
            assert_eq!(linear.asset_usage, settings.asset_usage);
            let invalid = ImageLoaderSettings {
                texture_format: Some(TextureFormat::R32Float),
                ..Default::default()
            };
            assert!(apply_settings(image, &invalid).is_err());
        }
    }
    #[test]
    fn malformed_input_returns_error() {
        for bytes in [
            &[][..],
            &b"not a texture"[..],
            &b"\xabKTX 20\xbb\r\n\x1a\n"[..],
        ] {
            assert!(decode(bytes, CompressedImageFormats::NONE).is_err());
            assert!(decode_uastc_ktx2_base_mip(bytes, 16384, 67_108_864).is_err());
        }
    }

    #[test]
    fn base_mip_decode_transcodes_only_level_zero_and_preflights_dimensions() {
        // Synthetic 4x4 UASTC KTX2 with 2 mip levels where level 1 has an intentionally
        // invalid/corrupted offset so transcoding level 1 would fail, proving only level 0 runs.
        let mut ktx2 = vec![0u8; 200];
        ktx2[..12].copy_from_slice(b"\xabKTX 20\xbb\r\n\x1a\n");
        for (offset, value) in [
            (16, 1u32),
            (20, 4),
            (24, 4),
            (36, 1),
            (40, 2), // 2 mip levels
            (48, 128), // dfdByteOffset (after 80-byte header + 2*24-byte level index = 128)
            (52, 44),  // dfdByteLength
            (128, 44),
            (136, 2 | (40 << 16)),
            (140, 166 | (1 << 8) | (2 << 16)),
            (144, 3 | (3 << 8)),
            (148, 16),
            (156, (127 << 16) | (3 << 24)),
            (168, u32::MAX),
        ] {
            ktx2[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
        }
        // Level 0 index (bytes 80..104): valid 16-byte UASTC block at offset 176
        for (offset, value) in [(80, 176u64), (88, 16), (96, 16)] {
            ktx2[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
        }
        // Level 1 index (bytes 104..128): valid location at offset 192 (8 bytes)
        for (offset, value) in [(104, 192u64), (112, 8), (120, 8)] {
            ktx2[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
        }
        let solid = 0x17u64 | (40 << 5) | (80 << 13) | (120 << 21) | (255 << 29);
        ktx2[176..184].copy_from_slice(&solid.to_le_bytes());

        let img = decode_uastc_ktx2_base_mip(&ktx2, 16384, 67_108_864)
            .expect("base-mip decode succeeds");
        assert_eq!(img.size(), UVec2::new(4, 4));
        assert_eq!(img.texture_descriptor.mip_level_count, 1);
        assert_eq!(img.texture_descriptor.format, TextureFormat::Rgba8UnormSrgb);
        let data = img.data.as_ref().expect("base mip pixels");
        assert_eq!(data.len(), 4 * 4 * 4);
        assert_eq!(&data[0..4], &[40, 80, 120, 255]);

        // Preflight rejects oversized dimensions BEFORE attempting transcode.
        let mut huge = vec![0u8; 80];
        huge[..12].copy_from_slice(b"\xabKTX 20\xbb\r\n\x1a\n");
        huge[20..24].copy_from_slice(&16384u32.to_le_bytes());
        huge[24..28].copy_from_slice(&16384u32.to_le_bytes());
        huge[36..40].copy_from_slice(&1u32.to_le_bytes());
        let err = decode_uastc_ktx2_base_mip(&huge, 16384, 67_108_864)
            .expect_err("16384x16384 exceeds 64M pixel budget");
        assert!(err.to_string().contains("pixel limit"));
    }
}
