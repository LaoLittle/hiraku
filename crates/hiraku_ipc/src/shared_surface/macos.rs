//! macOS zero-copy shared GPU surface backend using global `IOSurface` + Metal.

use std::ptr::NonNull;

use objc2_core_foundation::{CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType};
#[allow(deprecated)]
use objc2_io_surface::kIOSurfaceIsGlobal;
use objc2_io_surface::{
    IOSurfaceRef, kIOSurfaceAllocSize, kIOSurfaceBytesPerElement, kIOSurfaceBytesPerRow,
    kIOSurfaceHeight, kIOSurfacePixelFormat, kIOSurfaceWidth,
};
use objc2_metal::{
    MTLDevice, MTLPixelFormat, MTLStorageMode, MTLTextureDescriptor, MTLTextureType,
    MTLTextureUsage,
};

use crate::error::IpcError;
use crate::protocol::{SharedPixelFormat, SharedSurfaceBackend, SharedSurfaceHandle};
use crate::shared_surface::{
    ExportBackendState, ExportedSharedSurface, ImportBackendState, ImportedSharedSurface, align_up,
    shared_texture_descriptor,
};

#[link(name = "IOSurface", kind = "framework")]
unsafe extern "C" {}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {}

/// FourCC `'RGBA'` (`0x52474241`) matching 32-bit `MTLPixelFormat::RGBA8Unorm`.
const IOSURFACE_PIXEL_FORMAT_RGBA: i32 = 0x5247_4241_u32 as i32;

/// Metal / IOSurface row stride alignment in bytes.
const IOSURFACE_ROW_ALIGNMENT: u32 = 64;

/// Thread-safe holder keeping an `IOSurfaceRef` retained until `wgpu-hal` drops the `MTLTexture`.
///
/// `IOSurfaceRef` is a reference-counted CoreFoundation object whose `CFRetain` / `CFRelease`
/// operations are atomic and thread-safe.
struct RetainedIoSurface(NonNull<IOSurfaceRef>);

unsafe impl Send for RetainedIoSurface {}
unsafe impl Sync for RetainedIoSurface {}

impl RetainedIoSurface {
    fn from_retained(surface: CFRetained<IOSurfaceRef>) -> Self {
        Self(CFRetained::into_raw(surface))
    }
}

impl Drop for RetainedIoSurface {
    fn drop(&mut self) {
        // Reconstruct CFRetained so CoreFoundation decrements the retain count cleanly.
        let _owned = unsafe { CFRetained::from_raw(self.0) };
    }
}

pub(crate) fn is_supported(device: &wgpu::Device) -> bool {
    unsafe { device.as_hal::<wgpu_hal::api::Metal>().is_some() }
}

pub(crate) fn export_surface(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    format: SharedPixelFormat,
) -> Result<Option<ExportedSharedSurface>, IpcError> {
    if !is_supported(device) {
        return Ok(None);
    }

    let bytes_per_element = format.bytes_per_pixel();
    let bytes_per_row = align_up(
        width
            .checked_mul(bytes_per_element)
            .ok_or_else(|| IpcError::SharedSurface("IOSurface row stride overflow".into()))?,
        IOSURFACE_ROW_ALIGNMENT,
    );
    let alloc_size = (bytes_per_row as i64)
        .checked_mul(height as i64)
        .ok_or_else(|| IpcError::SharedSurface("IOSurface allocation size overflow".into()))?;

    let surface = create_global_iosurface(width, height, bytes_per_element, bytes_per_row, alloc_size)?;
    let iosurface_id = surface.id();
    if iosurface_id == 0 {
        return Err(IpcError::SharedSurface(
            "IOSurfaceGetID returned 0 (surface is not global)".into(),
        ));
    }

    let texture = wrap_iosurface_as_wgpu_texture(
        device,
        surface,
        width,
        height,
        format,
        "hiraku_ipc_exported_iosurface",
        wgpu::wgt::TextureUses::UNINITIALIZED,
    )?;

    Ok(Some(ExportedSharedSurface {
        texture,
        handle: SharedSurfaceHandle::MacOsIoSurface {
            iosurface_id,
            bytes_per_row,
        },
        width,
        height,
        format,
        backend: SharedSurfaceBackend::MacOsIoSurface,
        state: ExportBackendState::ZeroCopy,
    }))
}

pub(crate) fn import_surface(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    format: SharedPixelFormat,
    iosurface_id: u32,
    _bytes_per_row: u32,
) -> Result<ImportedSharedSurface, IpcError> {
    let surface = IOSurfaceRef::lookup(iosurface_id).ok_or_else(|| {
        IpcError::SharedSurface(format!("IOSurfaceLookup({iosurface_id}) returned null"))
    })?;

    let texture = wrap_iosurface_as_wgpu_texture(
        device,
        surface,
        width,
        height,
        format,
        "hiraku_ipc_imported_iosurface",
        wgpu::wgt::TextureUses::RESOURCE,
    )?;

    Ok(ImportedSharedSurface {
        texture,
        width,
        height,
        format,
        backend: SharedSurfaceBackend::MacOsIoSurface,
        state: ImportBackendState::ZeroCopy,
    })
}

fn create_global_iosurface(
    width: u32,
    height: u32,
    bytes_per_element: u32,
    bytes_per_row: u32,
    alloc_size: i64,
) -> Result<CFRetained<IOSurfaceRef>, IpcError> {
    let cf_width = CFNumber::new_i32(width as i32);
    let cf_height = CFNumber::new_i32(height as i32);
    let cf_bpe = CFNumber::new_i32(bytes_per_element as i32);
    let cf_bpr = CFNumber::new_i32(bytes_per_row as i32);
    let cf_alloc = CFNumber::new_i64(alloc_size);
    let cf_pixfmt = CFNumber::new_i32(IOSURFACE_PIXEL_FORMAT_RGBA);
    let cf_global = CFBoolean::new(true);

    #[allow(deprecated)]
    let keys: [&CFString; 7] = unsafe {
        [
            kIOSurfaceWidth,
            kIOSurfaceHeight,
            kIOSurfaceBytesPerElement,
            kIOSurfaceBytesPerRow,
            kIOSurfaceAllocSize,
            kIOSurfacePixelFormat,
            kIOSurfaceIsGlobal,
        ]
    };
    let values: [&CFType; 7] = [
        cf_width.as_ref(),
        cf_height.as_ref(),
        cf_bpe.as_ref(),
        cf_bpr.as_ref(),
        cf_alloc.as_ref(),
        cf_pixfmt.as_ref(),
        cf_global.as_ref(),
    ];

    let dict = CFDictionary::<CFString, CFType>::from_slices(&keys, &values);
    let surface = unsafe { IOSurfaceRef::new(dict.as_opaque()) }.ok_or_else(|| {
        IpcError::SharedSurface(format!(
            "IOSurfaceCreate failed for {width}x{height} (bytes_per_row={bytes_per_row})"
        ))
    })?;

    Ok(surface)
}

fn wrap_iosurface_as_wgpu_texture(
    device: &wgpu::Device,
    surface: CFRetained<IOSurfaceRef>,
    width: u32,
    height: u32,
    format: SharedPixelFormat,
    label: &str,
    initial_state: wgpu::wgt::TextureUses,
) -> Result<wgpu::Texture, IpcError> {
    let hal_tex = {
        let hal_device = unsafe { device.as_hal::<wgpu_hal::api::Metal>() }.ok_or_else(|| {
            IpcError::SharedSurface("wgpu::Device is not backed by Metal HAL".into())
        })?;
        let raw_device = hal_device.raw_device();

        let mtl_pixel_format = match format {
            SharedPixelFormat::Rgba8UnormSrgb => MTLPixelFormat::RGBA8Unorm,
        };

        let mtl_desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                mtl_pixel_format,
                width as usize,
                height as usize,
                false,
            )
        };
        mtl_desc.setUsage(
            MTLTextureUsage::ShaderRead
                | MTLTextureUsage::RenderTarget
                | MTLTextureUsage::PixelFormatView,
        );
        let storage_mode = if raw_device.hasUnifiedMemory() {
            MTLStorageMode::Shared
        } else {
            MTLStorageMode::Managed
        };
        mtl_desc.setStorageMode(storage_mode);

        let mtl_texture = raw_device
            .newTextureWithDescriptor_iosurface_plane(&mtl_desc, &surface, 0)
            .ok_or_else(|| {
                IpcError::SharedSurface(
                    "MTLDevice::newTextureWithDescriptor:iosurface:plane: returned nil".into(),
                )
            })?;

        let retained_surface = RetainedIoSurface::from_retained(surface);
        let copy_size = wgpu_hal::CopyExtent {
            width,
            height,
            depth: 1,
        };

        unsafe {
            wgpu_hal::metal::Device::texture_from_raw(
                mtl_texture,
                format.texture_format(),
                MTLTextureType::Type2D,
                1,
                1,
                copy_size,
                Some(Box::new(move || {
                    drop(retained_surface);
                })),
            )
        }
    };

    let desc = shared_texture_descriptor(Some(label), width, height, format);
    let texture = unsafe {
        device.create_texture_from_hal::<wgpu_hal::api::Metal>(hal_tex, &desc, initial_state)
    };
    Ok(texture)
}
