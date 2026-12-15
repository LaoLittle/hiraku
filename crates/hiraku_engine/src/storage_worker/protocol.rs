use bevy::{asset::RenderAssetUsages, image::Image};
use serde::{Deserialize, Serialize};
use wgpu_types::{Extent3d, TextureDimension, TextureFormat};

use crate::storage::{EncodedSlotSave, PreparedExecution};

pub(super) const VERSION: u16 = 4;
pub(super) const MAX_TRANSFER_BYTES: usize = 256 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
pub(super) struct PortableImage {
    size: Extent3d,
    dimension: TextureDimension,
    format: TextureFormat,
    #[serde(with = "serde_bytes")]
    bytes: Vec<u8>,
}

impl PortableImage {
    pub(super) fn from_image(mut image: Image) -> Result<Self, String> {
        let bytes = image.data.take().ok_or("thumbnail has no CPU pixel data")?;
        if bytes.len() > MAX_TRANSFER_BYTES { return Err("thumbnail transfer byte budget exceeded".into()); }
        Ok(Self {
            size: image.texture_descriptor.size,
            dimension: image.texture_descriptor.dimension,
            format: image.texture_descriptor.format,
            bytes,
        })
    }

    pub(super) fn len(&self) -> usize { self.bytes.len() }

    pub(super) fn into_image(self) -> Result<Image, String> {
        if self.bytes.len() > MAX_TRANSFER_BYTES { return Err("thumbnail transfer byte budget exceeded".into()); }
        let mut image = Image::new_uninit(self.size, self.dimension, self.format, RenderAssetUsages::MAIN_WORLD);
        image.data = Some(self.bytes);
        Ok(image)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", content = "payload")]
pub(super) enum Job {
    Preview(PortableImage),
    Decode(#[serde(with = "serde_bytes")] Vec<u8>),
    InspectIndex(#[serde(with = "serde_bytes")] Vec<u8>),
    ValidateSnapshot(#[serde(with = "serde_bytes")] Vec<u8>),
    Save {
        version: u32,
        resume_script: String,
        execution: PreparedExecution,
        #[serde(with = "serde_bytes")]
        thumbnail: Vec<u8>,
        image: Option<PortableImage>,
    },
}

impl Job {
    pub(super) fn transfer_bytes(&self) -> usize {
        match self {
            Self::Preview(image) => image.len(),
            Self::Decode(bytes) | Self::InspectIndex(bytes) | Self::ValidateSnapshot(bytes) => bytes.len(),
            Self::Save { thumbnail, image, .. } => thumbnail.len() + image.as_ref().map_or(0, PortableImage::len),
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Request {
    pub(super) protocol: u16,
    pub(super) id: u32,
    pub(super) job: Job,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", content = "payload")]
pub(super) enum Reply {
    Preview(#[serde(with = "serde_bytes")] Vec<u8>),
    Image(PortableImage),
    Save { encoded: EncodedSlotSave, thumbnail_error: Option<String> },
    SnapshotInspection(Result<(u32, String), String>),
    Index(Result<crate::storage::SlotIndex, crate::storage::CachedIndexError>),
}

#[derive(Serialize, Deserialize)]
pub(super) struct Response {
    pub(super) protocol: u16,
    pub(super) id: u32,
    pub(super) result: Result<Reply, String>,
}
