//! Cross-platform shared-memory file fallback for software/noop adapters.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::mpsc;

use uuid::Uuid;

use crate::error::IpcError;
use crate::protocol::{SharedPixelFormat, SharedSurfaceBackend, SharedSurfaceHandle};
use crate::shared_surface::{
    ExportBackendState, ExportedSharedSurface, ImportBackendState, ImportedSharedSurface, align_up,
    shared_texture_descriptor,
};

/// WebGPU `COPY_BYTES_PER_ROW_ALIGNMENT` (256 bytes).
const SHM_ROW_ALIGNMENT: u32 = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;

pub(crate) struct ShmExportState {
    path: PathBuf,
    bytes_per_row: u32,
    byte_len: usize,
    staging_buffer: wgpu::Buffer,
}

impl Drop for ShmExportState {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl ShmExportState {
    pub(crate) fn copy_texture_to_file(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        texture: &wgpu::Texture,
        width: u32,
        height: u32,
    ) -> Result<(), IpcError> {
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("hiraku_ipc_shm_readback"),
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &self.staging_buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.bytes_per_row),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        queue.submit(std::iter::once(encoder.finish()));

        let slice = self.staging_buffer.slice(..);
        let (tx, rx) = mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|err| IpcError::SharedSurface(format!("wgpu device poll failed: {err}")))?;

        rx.recv()
            .map_err(|_| IpcError::SharedSurface("SHM readback map channel dropped".into()))?
            .map_err(|err| IpcError::SharedSurface(format!("SHM staging map failed: {err}")))?;

        let write_result = (|| -> Result<(), IpcError> {
            let mapped = slice
                .get_mapped_range()
                .map_err(|err| IpcError::SharedSurface(format!("SHM mapped range error: {err}")))?;
            let mut file = OpenOptions::new().write(true).open(&self.path)?;
            file.seek(SeekFrom::Start(0))?;
            file.write_all(&mapped[..self.byte_len])?;
            file.flush()?;
            Ok(())
        })();

        self.staging_buffer.unmap();
        write_result
    }
}

pub(crate) struct ShmImportState {
    path: PathBuf,
    bytes_per_row: u32,
    byte_len: usize,
}

impl ShmImportState {
    pub(crate) fn upload_file_to_texture(
        &self,
        queue: &wgpu::Queue,
        texture: &wgpu::Texture,
        width: u32,
        height: u32,
    ) -> Result<(), IpcError> {
        let mut file = File::open(&self.path)?;
        let mut data = vec![0u8; self.byte_len];
        file.read_exact(&mut data)?;

        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(self.bytes_per_row),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        Ok(())
    }
}

pub(crate) fn export_surface(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    format: SharedPixelFormat,
) -> Result<ExportedSharedSurface, IpcError> {
    let unaligned = width
        .checked_mul(format.bytes_per_pixel())
        .ok_or_else(|| IpcError::SharedSurface("SHM row stride overflow".into()))?;
    let bytes_per_row = align_up(unaligned, SHM_ROW_ALIGNMENT);
    let byte_len = (bytes_per_row as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| IpcError::SharedSurface("SHM buffer size overflow".into()))?;

    let filename = format!(
        "hiraku-shm-{}-{}.raw",
        std::process::id(),
        Uuid::new_v4().simple()
    );
    let path = std::env::temp_dir().join(filename);
    let file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .read(true)
        .write(true)
        .open(&path)?;
    file.set_len(byte_len as u64)?;

    let desc = shared_texture_descriptor(Some("hiraku_ipc_shm_exported"), width, height, format);
    let texture = device.create_texture(&desc);

    let staging_buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("hiraku_ipc_shm_staging"),
        size: byte_len as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    Ok(ExportedSharedSurface {
        texture,
        handle: SharedSurfaceHandle::ShmFallback {
            path: path.clone(),
            byte_len,
            bytes_per_row,
        },
        width,
        height,
        format,
        backend: SharedSurfaceBackend::ShmFallback,
        state: ExportBackendState::Shm(ShmExportState {
            path,
            bytes_per_row,
            byte_len,
            staging_buffer,
        }),
    })
}

pub(crate) fn import_surface(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    format: SharedPixelFormat,
    path: PathBuf,
    byte_len: usize,
    bytes_per_row: u32,
) -> Result<ImportedSharedSurface, IpcError> {
    let desc = shared_texture_descriptor(Some("hiraku_ipc_shm_imported"), width, height, format);
    let texture = device.create_texture(&desc);

    Ok(ImportedSharedSurface {
        texture,
        width,
        height,
        format,
        backend: SharedSurfaceBackend::ShmFallback,
        state: ImportBackendState::Shm(ShmImportState {
            path,
            bytes_per_row,
            byte_len,
        }),
    })
}
