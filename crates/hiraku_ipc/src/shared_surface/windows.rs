//! Windows zero-copy shared GPU surface backend using Direct3D 12 named NT shared handles.

use uuid::Uuid;
use windows::Win32::Foundation::{CloseHandle, GENERIC_ALL, HANDLE};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_CPU_PAGE_PROPERTY_UNKNOWN, D3D12_HEAP_FLAG_SHARED, D3D12_HEAP_PROPERTIES,
    D3D12_HEAP_TYPE_DEFAULT, D3D12_MEMORY_POOL_UNKNOWN, D3D12_RESOURCE_DESC,
    D3D12_RESOURCE_DIMENSION_TEXTURE2D, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
    D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS, D3D12_RESOURCE_STATE_COMMON,
    D3D12_TEXTURE_LAYOUT_UNKNOWN, ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_TYPELESS, DXGI_SAMPLE_DESC};
use windows_core::PCWSTR;

use crate::error::IpcError;
use crate::protocol::{SharedPixelFormat, SharedSurfaceBackend, SharedSurfaceHandle};
use crate::shared_surface::{
    ExportBackendState, ExportedSharedSurface, ImportBackendState, ImportedSharedSurface,
    shared_texture_descriptor,
};

/// Owns the named NT `HANDLE` returned by `ID3D12Device::CreateSharedHandle` so it stays open
/// while the exported surface is alive and is closed cleanly on drop.
pub(crate) struct OwnedSharedHandle(HANDLE);

unsafe impl Send for OwnedSharedHandle {}
unsafe impl Sync for OwnedSharedHandle {}

impl Drop for OwnedSharedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

pub(crate) fn is_supported(device: &wgpu::Device) -> bool {
    unsafe { device.as_hal::<wgpu_hal::api::Dx12>().is_some() }
}

pub(crate) fn export_surface(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    format: SharedPixelFormat,
) -> Result<Option<ExportedSharedSurface>, IpcError> {
    let nt_handle_name = format!(
        "Local\\HirakuIpcSurface-{}-{}",
        std::process::id(),
        Uuid::new_v4().simple()
    );
    let wide_name: Vec<u16> = nt_handle_name
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    let (hal_tex, owned_handle) = {
        let Some(hal_device) = (unsafe { device.as_hal::<wgpu_hal::api::Dx12>() }) else {
            return Ok(None);
        };
        let raw_device = hal_device.raw_device();

        let heap_props = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_UNKNOWN,
            MemoryPoolPreference: D3D12_MEMORY_POOL_UNKNOWN,
            CreationNodeMask: 0,
            VisibleNodeMask: 0,
        };

        let dxgi_format = match format {
            SharedPixelFormat::Rgba8UnormSrgb => DXGI_FORMAT_R8G8B8A8_TYPELESS,
        };

        let resource_desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Alignment: 0,
            Width: u64::from(width),
            Height: height,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: dxgi_format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET
                | D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS,
        };

        let mut resource: Option<ID3D12Resource> = None;
        unsafe {
            raw_device.CreateCommittedResource(
                &heap_props,
                D3D12_HEAP_FLAG_SHARED,
                &resource_desc,
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut resource,
            )
        }
        .map_err(|err| {
            IpcError::SharedSurface(format!("DX12 CreateCommittedResource failed: {err}"))
        })?;

        let resource = resource.ok_or_else(|| {
            IpcError::SharedSurface("DX12 CreateCommittedResource returned null resource".into())
        })?;

        let shared_handle = unsafe {
            raw_device.CreateSharedHandle(
                &resource,
                None,
                GENERIC_ALL.0,
                PCWSTR(wide_name.as_ptr()),
            )
        }
        .map_err(|err| {
            IpcError::SharedSurface(format!("DX12 CreateSharedHandle failed: {err}"))
        })?;

        let extent = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let hal_tex = unsafe {
            wgpu_hal::dx12::Device::texture_from_raw(
                resource,
                format.texture_format(),
                wgpu::TextureDimension::D2,
                extent,
                1,
                1,
            )
        };

        (hal_tex, OwnedSharedHandle(shared_handle))
    };

    let desc = shared_texture_descriptor(
        Some("hiraku_ipc_exported_dx12_surface"),
        width,
        height,
        format,
    );
    let texture = unsafe {
        device.create_texture_from_hal::<wgpu_hal::api::Dx12>(
            hal_tex,
            &desc,
            wgpu::wgt::TextureUses::UNINITIALIZED,
        )
    };

    Ok(Some(ExportedSharedSurface {
        texture,
        handle: SharedSurfaceHandle::WindowsDx12SharedHandle { nt_handle_name },
        width,
        height,
        format,
        backend: SharedSurfaceBackend::WindowsDx12SharedHandle,
        state: ExportBackendState::WindowsHandle(owned_handle),
    }))
}

pub(crate) fn import_surface(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    format: SharedPixelFormat,
    nt_handle_name: &str,
) -> Result<ImportedSharedSurface, IpcError> {
    let wide_name: Vec<u16> = nt_handle_name
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    let hal_tex = {
        let hal_device = unsafe { device.as_hal::<wgpu_hal::api::Dx12>() }.ok_or_else(|| {
            IpcError::SharedSurface("wgpu::Device is not backed by DX12 HAL".into())
        })?;
        let raw_device = hal_device.raw_device();

        let opened_handle = unsafe {
            raw_device.OpenSharedHandleByName(PCWSTR(wide_name.as_ptr()), GENERIC_ALL.0)
        }
        .map_err(|err| {
            IpcError::SharedSurface(format!(
                "DX12 OpenSharedHandleByName('{nt_handle_name}') failed: {err}"
            ))
        })?;

        let _handle_guard = OwnedSharedHandle(opened_handle);

        let mut resource: Option<ID3D12Resource> = None;
        unsafe { raw_device.OpenSharedHandle(opened_handle, &mut resource) }.map_err(|err| {
            IpcError::SharedSurface(format!("DX12 OpenSharedHandle failed: {err}"))
        })?;

        let resource = resource.ok_or_else(|| {
            IpcError::SharedSurface("DX12 OpenSharedHandle returned null resource".into())
        })?;

        let extent = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        unsafe {
            wgpu_hal::dx12::Device::texture_from_raw(
                resource,
                format.texture_format(),
                wgpu::TextureDimension::D2,
                extent,
                1,
                1,
            )
        }
    };

    let desc = shared_texture_descriptor(
        Some("hiraku_ipc_imported_dx12_surface"),
        width,
        height,
        format,
    );
    let texture = unsafe {
        device.create_texture_from_hal::<wgpu_hal::api::Dx12>(
            hal_tex,
            &desc,
            wgpu::wgt::TextureUses::UNINITIALIZED,
        )
    };

    Ok(ImportedSharedSurface {
        texture,
        width,
        height,
        format,
        backend: SharedSurfaceBackend::WindowsDx12SharedHandle,
        state: ImportBackendState::ZeroCopy,
    })
}
