use crate::VideoPlaybackId;
use hiraku_codec::{VideoFrame, VideoPixels};
use std::{collections::BTreeMap, sync::{Arc, atomic::{AtomicBool, Ordering}}};

use bevy::{
    prelude::*,
    render::{
        Render, RenderApp, RenderSystems,
        extract_resource::{ExtractResource, ExtractResourcePlugin},
        render_asset::RenderAssets,
        render_resource::{Extent3d, TexelCopyBufferLayout},
        renderer::RenderQueue,
        texture::GpuImage,
    },
};

#[derive(Clone, Default, Resource, ExtractResource)]
#[extract_app(RenderApp)]
pub(crate) struct VideoUploads(pub BTreeMap<VideoPlaybackId, VideoUpload>);

/// Shared with the owner of a named video surface. Only render-world texture
/// preparation / plane upload may acknowledge the first presented frame.
#[derive(Clone, Debug, Default)]
pub struct VideoFirstFrame(Arc<AtomicBool>);

impl VideoFirstFrame {
    pub fn uploaded(&self) -> bool { self.0.load(Ordering::Acquire) }
}

#[derive(Clone, Default)]
pub(crate) struct VideoUpload {
    generation: u64,
    // Extraction clones only handles and the Arc, never the decoded pixels.
    frame: Option<Arc<VideoFrame>>,
    images: [Handle<Image>; 3],
    pub(crate) first_frame: Option<VideoFirstFrame>,
    packed_planes: u8,
}

impl VideoUpload {
    pub fn awaiting_first_frame(&self) -> bool {
        self.first_frame.as_ref().is_some_and(|receipt| !receipt.uploaded())
    }

    /// Packed pixels travel as Bevy image assets rather than through write_plane.
    /// These handles refer to fresh textures containing this playback's first frame.
    pub fn track_packed(&mut self, images: [Handle<Image>; 3], count: u8) {
        self.images = images;
        self.packed_planes = count;
    }

    fn confirm_packed(&self, prepared: impl FnMut(&Handle<Image>) -> bool) {
        if let Some(receipt) = &self.first_frame && !receipt.uploaded()
            && self.images[..usize::from(self.packed_planes)].iter().all(prepared)
        {
            receipt.0.store(true, Ordering::Release);
        }
    }

    pub fn clear(&mut self) {
        if self.frame.take().is_some() || self.packed_planes != 0 {
            self.packed_planes = 0;
            self.generation = self.generation.wrapping_add(1).max(1);
            self.images = Default::default();
        }
    }

    /// Targets are Y/U/V for I420 and Y/UV/unused for NV12.
    pub fn publish(&mut self, frame: VideoFrame, images: [Handle<Image>; 3]) {
        self.generation = self.generation.wrapping_add(1).max(1);
        self.frame = Some(Arc::new(frame));
        self.images = images;
        self.packed_planes = 0;
    }
}

pub(crate) fn install_video_upload(app: &mut App) {
    app.init_resource::<VideoUploads>()
        .add_plugins(ExtractResourcePlugin::<VideoUploads>::default());
    if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
        render_app.add_systems(
            Render,
            upload_video_frame
                .in_set(RenderSystems::PrepareResources)
                .after(RenderSystems::PrepareAssets),
        );
    }
}

fn upload_video_frame(
    uploads: Res<VideoUploads>,
    gpu_images: Res<RenderAssets<GpuImage>>,
    render_queue: Res<RenderQueue>,
    mut generations: Local<BTreeMap<VideoPlaybackId, u64>>,
) {
    generations.retain(|id, _| uploads.0.contains_key(id));
    for (id, upload) in &uploads.0 {
        upload_frame(
            upload,
            &gpu_images,
            &render_queue,
            generations.entry(*id).or_default(),
        );
    }
}

fn upload_frame(
    upload: &VideoUpload,
    gpu_images: &RenderAssets<GpuImage>,
    render_queue: &RenderQueue,
    uploaded_generation: &mut u64,
) {
    if upload.packed_planes != 0 {
        upload.confirm_packed(|image| gpu_images.get(image).is_some());
        return;
    }
    if upload.generation == *uploaded_generation {
        return;
    }
    let Some(frame) = upload.frame.as_ref() else {
        *uploaded_generation = upload.generation;
        return;
    };

    let planes: [(&[u8], u32); 3];
    let count;
    match &frame.pixels {
        VideoPixels::I420Strided {
            planes: data,
            u_offset,
            v_offset,
            y_stride,
            chroma_stride,
        }
        | VideoPixels::Planar16 {
            planes: data,
            u_offset,
            v_offset,
            y_stride,
            chroma_stride,
            ..
        } => {
            planes = [
                (&data[..*u_offset], *y_stride),
                (&data[*u_offset..*v_offset], *chroma_stride),
                (&data[*v_offset..], *chroma_stride),
            ];
            count = 3;
        }
        VideoPixels::Nv12Strided {
            planes: data,
            uv_offset,
            y_stride,
            uv_stride,
        }
        | VideoPixels::P010 {
            planes: data,
            uv_offset,
            y_stride,
            uv_stride,
        } => {
            planes = [
                (&data[..*uv_offset], *y_stride),
                (&data[*uv_offset..], *uv_stride),
                (&[], 0),
            ];
            count = 2;
        }
        // Packed frames currently use Bevy Image asset updates in the presenter.
        VideoPixels::I420Planar { .. } | VideoPixels::Rgba(_) => return,
    }
    // Wait until every target is prepared before uploading any plane.
    let targets = upload.images.each_ref().map(|image| gpu_images.get(image));
    if targets[..count].iter().any(Option::is_none) {
        return;
    }
    for (index, (bytes, stride)) in planes[..count].iter().enumerate() {
        // Half-float planes work on baseline WebGPU without optional normalized
        // 16-bit texture features. Color/EOTF/gamut conversion stays on the GPU.
        let converted;
        let bytes = match frame.pixels {
            VideoPixels::Planar16 { bit_depth, .. } => {
                converted = float_plane(bytes, bit_depth, 0);
                converted.as_slice()
            }
            VideoPixels::P010 { .. } => {
                converted = float_plane(bytes, 10, 6);
                converted.as_slice()
            }
            _ => *bytes,
        };
        let (width, height) = if index == 0 {
            (frame.width, frame.height)
        } else {
            (frame.chroma_width, frame.chroma_height)
        };
        write_plane(
            &render_queue,
            targets[index].expect("upload targets were checked"),
            bytes,
            *stride,
            width,
            height,
        );
    }
    *uploaded_generation = upload.generation;
    if let Some(receipt) = &upload.first_frame {
        receipt.0.store(true, Ordering::Release);
    }
}

fn float_plane(bytes: &[u8], bit_depth: u8, shift: u8) -> Vec<u8> {
    let maximum = ((1u32 << bit_depth) - 1) as f32;
    bytes
        .chunks_exact(2)
        .flat_map(|b| {
            let sample = u16::from_le_bytes([b[0], b[1]]) >> shift;
            half::f16::from_f32(sample as f32 / maximum).to_le_bytes()
        })
        .collect()
}

fn write_plane(
    render_queue: &RenderQueue,
    gpu_image: &GpuImage,
    bytes: &[u8],
    stride: u32,
    width: u32,
    height: u32,
) {
    render_queue.write_texture(
        gpu_image.texture.as_image_copy(),
        bytes,
        TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(stride),
            rows_per_image: Some(height),
        },
        Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_first_frame_acknowledges_all_planes_and_only_its_playback() {
        let mut images = Assets::<Image>::default();
        let planes: [Handle<Image>; 3] = std::array::from_fn(|_| images.add(Image::default()));
        let first = VideoFirstFrame::default();
        let replacement = VideoFirstFrame::default();
        let mut upload = VideoUpload { first_frame: Some(first.clone()), ..Default::default() };
        upload.track_packed(planes.clone(), 3);
        let extracted = upload.clone();
        upload.first_frame = Some(replacement.clone());
        extracted.confirm_packed(|image| image != &planes[1]);
        assert!(!first.uploaded());
        extracted.confirm_packed(|_| true);
        assert!(first.uploaded());
        assert!(!replacement.uploaded(), "a late render acknowledgement cannot release the next playback");
    }

    #[test]
    fn high_depth_upload_preserves_endpoints_and_alignment() {
        for (depth, shift) in [(10, 6), (10, 0), (12, 0)] {
            let max = (1u16 << depth) - 1;
            let bytes: Vec<_> = [0, max / 2, max]
                .into_iter()
                .flat_map(|sample| (sample << shift).to_le_bytes())
                .collect();
            let floats: Vec<_> = float_plane(&bytes, depth, shift)
                .chunks_exact(2)
                .map(|v| half::f16::from_le_bytes([v[0], v[1]]).to_f32())
                .collect();
            assert_eq!(floats[0], 0.0);
            assert!((floats[1] - 0.5).abs() < 0.001);
            assert_eq!(floats[2], 1.0);
        }
    }

    fn frame(timestamp: i64) -> VideoFrame {
        VideoFrame {
            timestamp,
            width: 2,
            height: 2,
            chroma_width: 1,
            chroma_height: 1,
            color_transform: hiraku_codec::YuvColorTransform::from_luma_coefficients(
                0.2126, 0.0722, false,
            ),
            transfer: hiraku_codec::TransferFunction::Srgb,
            pixels: VideoPixels::I420Strided {
                planes: Arc::from([0u8; 6]),
                u_offset: 4,
                v_offset: 5,
                y_stride: 2,
                chroma_stride: 1,
            },
        }
    }

    #[test]
    fn per_playback_uploads_do_not_overwrite_sibling_frames_or_copy_pixels() {
        let mut uploads = VideoUploads::default();
        uploads
            .0
            .entry(VideoPlaybackId(1))
            .or_default()
            .publish(frame(10), Default::default());
        uploads
            .0
            .entry(VideoPlaybackId(2))
            .or_default()
            .publish(frame(20), Default::default());
        let extracted = uploads.clone();
        assert!(Arc::ptr_eq(
            uploads.0[&VideoPlaybackId(1)]
                .frame
                .as_ref()
                .expect("first"),
            extracted.0[&VideoPlaybackId(1)]
                .frame
                .as_ref()
                .expect("extracted")
        ));
        uploads.0.remove(&VideoPlaybackId(1));
        assert_eq!(
            uploads.0[&VideoPlaybackId(2)]
                .frame
                .as_ref()
                .expect("second")
                .timestamp,
            20
        );
        uploads
            .0
            .get_mut(&VideoPlaybackId(2))
            .expect("slot")
            .clear();
        assert!(uploads.0[&VideoPlaybackId(2)].frame.is_none());
        assert_eq!(
            extracted.0[&VideoPlaybackId(2)]
                .frame
                .as_ref()
                .expect("render snapshot")
                .timestamp,
            20
        );
    }
}
