//! Platform zero-copy shared GPU surface abstraction with graceful SHM fallback.
//!
//! - **macOS**: Global `IOSurface` + Metal (`MTLDevice::newTextureWithDescriptor:iosurface:plane:`
//!   -> `wgpu_hal::metal::Device::texture_from_raw`).
//! - **Windows**: Direct3D 12 `CreateCommittedResource(D3D12_HEAP_FLAG_SHARED)` +
//!   `CreateSharedHandle` / `OpenSharedHandleByName` -> `wgpu_hal::dx12::Device::texture_from_raw`.
//! - **Linux**: Vulkan `VK_KHR_external_memory_fd` + Unix `SCM_RIGHTS` ->
//!   `wgpu_hal::vulkan::Device::texture_from_raw`.
//! - **Fallback**: Shared-memory file staging (`ShmFallback`) when running on software/noop
//!   adapters or when the native HAL backend cannot export a shared texture.

cfg_select! {
    target_os = "macos" => {
        mod macos;
    },
    target_os = "windows" => {
        mod windows;
    },
    target_os = "linux" => {
        mod linux;
    },
    _ => {}
}
mod shm;

#[cfg(target_os = "linux")]
use std::os::fd::AsRawFd;
#[cfg(unix)]
use std::os::fd::{OwnedFd, RawFd};

use crate::error::IpcError;
use crate::protocol::{
    SHARED_SURFACE_SLOTS, SharedPixelFormat, SharedSurfaceBackend, SharedSurfaceHandle,
};
use crate::transport::ImportedFds;

/// Default texture usages enabled on all exported and imported shared surfaces.
pub const SHARED_TEXTURE_USAGES: wgpu::TextureUsages = wgpu::TextureUsages::COPY_SRC
    .union(wgpu::TextureUsages::COPY_DST)
    .union(wgpu::TextureUsages::TEXTURE_BINDING)
    .union(wgpu::TextureUsages::RENDER_ATTACHMENT);

const RGBA8_SRGB_VIEW_FORMATS: [wgpu::TextureFormat; 1] = [wgpu::TextureFormat::Rgba8UnormSrgb];

/// Builds the canonical `wgpu::TextureDescriptor` for a shared GPU surface.
///
/// Underlying storage is `Rgba8Unorm` with `[Rgba8UnormSrgb]` in `view_formats` so it matches
/// `HirakuCanvas` 1:1.
pub fn shared_texture_descriptor(
    label: Option<&str>,
    width: u32,
    height: u32,
    format: SharedPixelFormat,
) -> wgpu::TextureDescriptor<'_> {
    let view_formats: &'static [wgpu::TextureFormat] = match format {
        SharedPixelFormat::Rgba8UnormSrgb => &RGBA8_SRGB_VIEW_FORMATS,
    };
    wgpu::TextureDescriptor {
        label,
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: format.texture_format(),
        usage: SHARED_TEXTURE_USAGES,
        view_formats,
    }
}

/// Aligns `value` upward to the next multiple of `alignment` (must be a power of two).
#[inline]
pub(crate) const fn align_up(value: u32, alignment: u32) -> u32 {
    debug_assert!(alignment.is_power_of_two());
    (value + alignment - 1) & !(alignment - 1)
}

/// Detects the preferred [`SharedSurfaceBackend`] supported by `device` on this platform.
pub fn detect_preferred_backend(device: &wgpu::Device) -> SharedSurfaceBackend {
    cfg_select! {
        target_os = "macos" => {
            if macos::is_supported(device) {
                return SharedSurfaceBackend::MacOsIoSurface;
            }
        },
        target_os = "windows" => {
            if windows::is_supported(device) {
                return SharedSurfaceBackend::WindowsDx12SharedHandle;
            }
        },
        target_os = "linux" => {
            if linux::is_supported(device) {
                return SharedSurfaceBackend::LinuxVulkanExternalFd;
            }
        },
        _ => {
            let _ = device;
        }
    }
    SharedSurfaceBackend::ShmFallback
}

enum ExportBackendState {
    #[cfg(target_os = "macos")]
    ZeroCopy,
    #[cfg(target_os = "windows")]
    WindowsHandle(#[allow(dead_code)] windows::OwnedSharedHandle),
    #[cfg(target_os = "linux")]
    LinuxExternalFd(OwnedFd),
    Shm(shm::ShmExportState),
}

/// Runner-side GPU texture exported for cross-process sampling by the Editor host.
pub struct ExportedSharedSurface {
    texture: wgpu::Texture,
    handle: SharedSurfaceHandle,
    width: u32,
    height: u32,
    format: SharedPixelFormat,
    backend: SharedSurfaceBackend,
    state: ExportBackendState,
}

impl std::fmt::Debug for ExportedSharedSurface {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExportedSharedSurface")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("format", &self.format)
            .field("backend", &self.backend)
            .field("handle", &self.handle)
            .finish()
    }
}

impl ExportedSharedSurface {
    /// Allocates a cross-process shared GPU texture on `device`, preferring the platform's
    /// zero-copy GPU surface backend and falling back gracefully to `ShmFallback` if the
    /// adapter does not support native export.
    pub fn create(
        device: &wgpu::Device,
        width: u32,
        height: u32,
        format: SharedPixelFormat,
    ) -> Result<Self, IpcError> {
        if width == 0 || height == 0 {
            return Err(IpcError::SharedSurface(format!(
                "shared surface dimensions must be non-zero, got {width}x{height}"
            )));
        }

        cfg_select! {
            target_os = "macos" => {
                if let Some(surface) = macos::export_surface(device, width, height, format)? {
                    return Ok(surface);
                }
            },
            target_os = "windows" => {
                if let Some(surface) = windows::export_surface(device, width, height, format)? {
                    return Ok(surface);
                }
            },
            target_os = "linux" => {
                if let Some(surface) = linux::export_surface(device, width, height, format)? {
                    return Ok(surface);
                }
            },
            _ => {}
        }

        Self::create_shm_fallback(device, width, height, format)
    }

    /// Allocates a triple-buffered set of cross-process shared GPU surfaces (`slot 0..3`)
    /// with sequential `fd_index` values (`0`, `1`, `2`) ready for
    /// [`crate::protocol::RunnerToHost::SurfaceSet`].
    pub fn create_triple_buffered(
        device: &wgpu::Device,
        width: u32,
        height: u32,
        format: SharedPixelFormat,
    ) -> Result<[Self; SHARED_SURFACE_SLOTS], IpcError> {
        let mut slot0 = Self::create(device, width, height, format)?;
        let mut slot1 = Self::create(device, width, height, format)?;
        let mut slot2 = Self::create(device, width, height, format)?;
        slot0.handle = slot0.handle.with_fd_index(0);
        slot1.handle = slot1.handle.with_fd_index(1);
        slot2.handle = slot2.handle.with_fd_index(2);
        Ok([slot0, slot1, slot2])
    }

    /// Allocates a triple-buffered set explicitly backed by [`SharedSurfaceBackend::ShmFallback`]
    /// (used when recovering from a zero-copy GPU surface import failure on the host).
    pub fn create_triple_buffered_shm_fallback(
        device: &wgpu::Device,
        width: u32,
        height: u32,
        format: SharedPixelFormat,
    ) -> Result<[Self; SHARED_SURFACE_SLOTS], IpcError> {
        let slot0 = Self::create_shm_fallback(device, width, height, format)?;
        let slot1 = Self::create_shm_fallback(device, width, height, format)?;
        let slot2 = Self::create_shm_fallback(device, width, height, format)?;
        Ok([slot0, slot1, slot2])
    }

    /// Explicitly allocates a shared-memory fallback surface (useful for testing or software
    /// adapters).
    pub fn create_shm_fallback(
        device: &wgpu::Device,
        width: u32,
        height: u32,
        format: SharedPixelFormat,
    ) -> Result<Self, IpcError> {
        if width == 0 || height == 0 {
            return Err(IpcError::SharedSurface(format!(
                "shared surface dimensions must be non-zero, got {width}x{height}"
            )));
        }
        shm::export_surface(device, width, height, format)
    }

    /// Underlying `wgpu::Texture` that the runner blits or renders into.
    pub fn texture(&self) -> &wgpu::Texture {
        &self.texture
    }

    /// Serializable cross-process handle to transmit in [`crate::protocol::RunnerToHost::SurfaceSet`].
    pub fn handle(&self) -> &SharedSurfaceHandle {
        &self.handle
    }

    /// Surface width in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Surface height in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Pixel format of the shared surface.
    pub fn format(&self) -> SharedPixelFormat {
        self.format
    }

    /// Active sharing backend for this surface.
    pub fn backend(&self) -> SharedSurfaceBackend {
        self.backend
    }

    /// Returns the raw export file descriptor to attach via `SCM_RIGHTS` on Linux Vulkan, or
    /// `None` on backends that do not pass FDs.
    #[cfg(unix)]
    pub fn export_raw_fd(&self) -> Option<RawFd> {
        cfg_select! {
            target_os = "linux" => {
                match &self.state {
                    ExportBackendState::LinuxExternalFd(fd) => Some(fd.as_raw_fd()),
                    _ => None,
                }
            },
            _ => {
                None
            }
        }
    }

    /// Flushes rendered pixels into shared memory when running on [`SharedSurfaceBackend::ShmFallback`].
    ///
    /// On zero-copy GPU backends (`IOSurface`, DX12, Vulkan external FD) this is a no-op because
    /// GPU memory is shared directly.
    pub fn sync_to_shared_memory(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> Result<(), IpcError> {
        match &self.state {
            ExportBackendState::Shm(shm_state) => {
                shm_state.copy_texture_to_file(device, queue, &self.texture, self.width, self.height)
            }
            #[cfg(target_os = "macos")]
            ExportBackendState::ZeroCopy => Ok(()),
            #[cfg(target_os = "windows")]
            ExportBackendState::WindowsHandle(_) => Ok(()),
            #[cfg(target_os = "linux")]
            ExportBackendState::LinuxExternalFd(_) => Ok(()),
        }
    }
}

enum ImportBackendState {
    ZeroCopy,
    Shm(shm::ShmImportState),
}

/// Host-side `wgpu::Texture` imported from a runner-exported [`SharedSurfaceHandle`].
pub struct ImportedSharedSurface {
    texture: wgpu::Texture,
    width: u32,
    height: u32,
    format: SharedPixelFormat,
    backend: SharedSurfaceBackend,
    state: ImportBackendState,
}

impl std::fmt::Debug for ImportedSharedSurface {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImportedSharedSurface")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("format", &self.format)
            .field("backend", &self.backend)
            .finish()
    }
}

impl ImportedSharedSurface {
    /// Opens a runner-exported shared surface on `device` (for backends that do not require
    /// ancillary Unix file descriptors, such as macOS `IOSurface`, Windows DX12, and `ShmFallback`).
    pub fn open(
        device: &wgpu::Device,
        width: u32,
        height: u32,
        format: SharedPixelFormat,
        handle: &SharedSurfaceHandle,
    ) -> Result<Self, IpcError> {
        Self::open_with_imported_fds(device, width, height, format, handle, &ImportedFds::empty())
    }

    /// Opens a runner-exported shared surface on `device`, providing any ancillary Unix file
    /// descriptors received alongside [`crate::protocol::RunnerToHost::SurfaceSet`].
    #[cfg(unix)]
    pub fn open_with_fds(
        device: &wgpu::Device,
        width: u32,
        height: u32,
        format: SharedPixelFormat,
        handle: &SharedSurfaceHandle,
        fds: &[OwnedFd],
    ) -> Result<Self, IpcError> {
        if width == 0 || height == 0 {
            return Err(IpcError::SharedSurface(format!(
                "shared surface dimensions must be non-zero, got {width}x{height}"
            )));
        }

        if let SharedSurfaceHandle::ShmFallback {
            path,
            byte_len,
            bytes_per_row,
        } = handle
        {
            return shm::import_surface(
                device,
                width,
                height,
                format,
                path.clone(),
                *byte_len,
                *bytes_per_row,
            );
        }

        cfg_select! {
            target_os = "macos" => {
                let _ = fds;
                if let SharedSurfaceHandle::MacOsIoSurface {
                    iosurface_id,
                    bytes_per_row,
                } = handle
                {
                    return macos::import_surface(
                        device,
                        width,
                        height,
                        format,
                        *iosurface_id,
                        *bytes_per_row,
                    );
                }
            },
            target_os = "linux" => {
                if let SharedSurfaceHandle::LinuxVulkanExternalFd {
                    fd_index,
                    allocation_size,
                    memory_type_index,
                    dedicated,
                } = handle
                {
                    return linux::import_surface(
                        device,
                        width,
                        height,
                        format,
                        fds,
                        *fd_index,
                        *allocation_size,
                        *memory_type_index,
                        *dedicated,
                    );
                }
            },
            _ => {
                let _ = (device, fds);
            }
        }

        Err(IpcError::SharedSurface(format!(
            "shared surface handle {:?} is not supported on this platform",
            handle.backend()
        )))
    }

    /// Cross-platform entry point accepting [`ImportedFds`] directly from
    /// [`crate::transport::IpcConnection::recv_message_and_fds`].
    pub fn open_with_imported_fds(
        device: &wgpu::Device,
        width: u32,
        height: u32,
        format: SharedPixelFormat,
        handle: &SharedSurfaceHandle,
        fds: &ImportedFds,
    ) -> Result<Self, IpcError> {
        cfg_select! {
            unix => {
                Self::open_with_fds(device, width, height, format, handle, fds.as_slice())
            },
            target_os = "windows" => {
                let _ = fds;
                if width == 0 || height == 0 {
                    return Err(IpcError::SharedSurface(format!(
                        "shared surface dimensions must be non-zero, got {width}x{height}"
                    )));
                }
                match handle {
                    SharedSurfaceHandle::WindowsDx12SharedHandle { nt_handle_name } => {
                        windows::import_surface(device, width, height, format, nt_handle_name)
                    }
                    SharedSurfaceHandle::ShmFallback {
                        path,
                        byte_len,
                        bytes_per_row,
                    } => shm::import_surface(
                        device,
                        width,
                        height,
                        format,
                        path.clone(),
                        *byte_len,
                        *bytes_per_row,
                    ),
                    other => Err(IpcError::SharedSurface(format!(
                        "shared surface handle {:?} is not supported on this platform",
                        other.backend()
                    ))),
                }
            },
            _ => {
                let _ = fds;
                match handle {
                    SharedSurfaceHandle::ShmFallback {
                        path,
                        byte_len,
                        bytes_per_row,
                    } => shm::import_surface(
                        device,
                        width,
                        height,
                        format,
                        path.clone(),
                        *byte_len,
                        *bytes_per_row,
                    ),
                    other => Err(IpcError::SharedSurface(format!(
                        "shared surface handle {:?} is not supported on this platform",
                        other.backend()
                    ))),
                }
            }
        }
    }

    /// Underlying imported `wgpu::Texture` (with `Rgba8UnormSrgb` view format enabled).
    pub fn texture(&self) -> &wgpu::Texture {
        &self.texture
    }

    /// Surface width in pixels.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Surface height in pixels.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Pixel format of the shared surface.
    pub fn format(&self) -> SharedPixelFormat {
        self.format
    }

    /// Active sharing backend for this surface.
    pub fn backend(&self) -> SharedSurfaceBackend {
        self.backend
    }

    /// Uploads pixels from shared memory into `self.texture()` when running on
    /// [`SharedSurfaceBackend::ShmFallback`].
    ///
    /// On zero-copy GPU backends this is a no-op.
    pub fn sync_from_shared_memory(&self, queue: &wgpu::Queue) -> Result<(), IpcError> {
        match &self.state {
            ImportBackendState::ZeroCopy => Ok(()),
            ImportBackendState::Shm(shm_state) => {
                shm_state.upload_file_to_texture(queue, &self.texture, self.width, self.height)
            }
        }
    }
}
