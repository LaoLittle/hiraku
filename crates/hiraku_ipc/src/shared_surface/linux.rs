//! Linux zero-copy shared GPU surface backend using Vulkan `VK_KHR_external_memory_fd`
//! + Unix `SCM_RIGHTS`.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

use ash::vk;

use crate::error::IpcError;
use crate::protocol::{SharedPixelFormat, SharedSurfaceBackend, SharedSurfaceHandle};
use crate::shared_surface::{
    ExportBackendState, ExportedSharedSurface, ImportBackendState, ImportedSharedSurface,
    shared_texture_descriptor,
};

pub(crate) fn is_supported(device: &wgpu::Device) -> bool {
    let Some(hal_device) = (unsafe { device.as_hal::<wgpu_hal::api::Vulkan>() }) else {
        return false;
    };
    hal_device
        .enabled_device_extensions()
        .contains(&ash::khr::external_memory_fd::NAME)
}

pub(crate) fn export_surface(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    format: SharedPixelFormat,
) -> Result<Option<ExportedSharedSurface>, IpcError> {
    let (hal_tex, exported_fd, allocation_size, memory_type_index) = {
        let Some(hal_device) = (unsafe { device.as_hal::<wgpu_hal::api::Vulkan>() }) else {
            return Ok(None);
        };
        if !hal_device
            .enabled_device_extensions()
            .contains(&ash::khr::external_memory_fd::NAME)
        {
            return Ok(None);
        }

        let raw_device = hal_device.raw_device();
        let raw_instance = hal_device.shared_instance().raw_instance();
        let physical_device = hal_device.raw_physical_device();

        let vk_format = match format {
            SharedPixelFormat::Rgba8UnormSrgb => vk::Format::R8G8B8A8_UNORM,
        };

        let mut external_image_info = vk::ExternalMemoryImageCreateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::OPAQUE_FD);

        let image_info = vk::ImageCreateInfo::default()
            .push_next(&mut external_image_info)
            .flags(vk::ImageCreateFlags::MUTABLE_FORMAT)
            .image_type(vk::ImageType::TYPE_2D)
            .format(vk_format)
            .extent(vk::Extent3D {
                width,
                height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(
                vk::ImageUsageFlags::TRANSFER_SRC
                    | vk::ImageUsageFlags::TRANSFER_DST
                    | vk::ImageUsageFlags::SAMPLED
                    | vk::ImageUsageFlags::COLOR_ATTACHMENT,
            )
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED);

        let image = unsafe { raw_device.create_image(&image_info, None) }
            .map_err(|err| IpcError::SharedSurface(format!("vkCreateImage failed: {err}")))?;

        let mem_reqs = unsafe { raw_device.get_image_memory_requirements(image) };
        let mem_props = unsafe { raw_instance.get_physical_device_memory_properties(physical_device) };
        let memory_type_index = find_memory_type_index(
            &mem_props,
            mem_reqs.memory_type_bits,
            vk::MemoryPropertyFlags::DEVICE_LOCAL,
        )
        .or_else(|| {
            find_memory_type_index(
                &mem_props,
                mem_reqs.memory_type_bits,
                vk::MemoryPropertyFlags::empty(),
            )
        })
        .ok_or_else(|| {
            unsafe { raw_device.destroy_image(image, None) };
            IpcError::SharedSurface("no suitable Vulkan memory type for external image".into())
        })?;

        let mut export_alloc_info = vk::ExportMemoryAllocateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::OPAQUE_FD);
        let mut dedicated_info = vk::MemoryDedicatedAllocateInfo::default().image(image);
        let alloc_info = vk::MemoryAllocateInfo::default()
            .push_next(&mut export_alloc_info)
            .push_next(&mut dedicated_info)
            .allocation_size(mem_reqs.size)
            .memory_type_index(memory_type_index);

        let memory = match unsafe { raw_device.allocate_memory(&alloc_info, None) } {
            Ok(mem) => mem,
            Err(err) => {
                unsafe { raw_device.destroy_image(image, None) };
                return Err(IpcError::SharedSurface(format!(
                    "vkAllocateMemory (external export) failed: {err}"
                )));
            }
        };

        if let Err(err) = unsafe { raw_device.bind_image_memory(image, memory, 0) } {
            unsafe {
                raw_device.free_memory(memory, None);
                raw_device.destroy_image(image, None);
            }
            return Err(IpcError::SharedSurface(format!(
                "vkBindImageMemory failed: {err}"
            )));
        }

        let ext_mem_fd = ash::khr::external_memory_fd::Device::new(raw_instance, raw_device);
        let get_fd_info = vk::MemoryGetFdInfoKHR::default()
            .memory(memory)
            .handle_type(vk::ExternalMemoryHandleTypeFlags::OPAQUE_FD);

        let raw_fd = match unsafe { ext_mem_fd.get_memory_fd(&get_fd_info) } {
            Ok(fd) => fd,
            Err(err) => {
                unsafe {
                    raw_device.free_memory(memory, None);
                    raw_device.destroy_image(image, None);
                }
                return Err(IpcError::SharedSurface(format!(
                    "vkGetMemoryFdKHR failed: {err}"
                )));
            }
        };
        let exported_fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };

        let hal_desc = build_hal_texture_desc(
            Some("hiraku_ipc_exported_vk_surface"),
            width,
            height,
            format,
        );
        let hal_tex = unsafe {
            hal_device.texture_from_raw(
                image,
                &hal_desc,
                None,
                wgpu_hal::vulkan::TextureMemory::Dedicated(memory),
            )
        };

        (hal_tex, exported_fd, mem_reqs.size, memory_type_index)
    };

    let desc = shared_texture_descriptor(
        Some("hiraku_ipc_exported_vk_surface"),
        width,
        height,
        format,
    );
    let texture = unsafe {
        device.create_texture_from_hal::<wgpu_hal::api::Vulkan>(
            hal_tex,
            &desc,
            wgpu::wgt::TextureUses::UNINITIALIZED,
        )
    };

    Ok(Some(ExportedSharedSurface {
        texture,
        handle: SharedSurfaceHandle::LinuxVulkanExternalFd {
            fd_index: 0,
            allocation_size,
            memory_type_index,
            dedicated: true,
        },
        width,
        height,
        format,
        backend: SharedSurfaceBackend::LinuxVulkanExternalFd,
        state: ExportBackendState::LinuxExternalFd(exported_fd),
    }))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn import_surface(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    format: SharedPixelFormat,
    fds: &[OwnedFd],
    fd_index: u32,
    allocation_size: u64,
    memory_type_index: u32,
    dedicated: bool,
) -> Result<ImportedSharedSurface, IpcError> {
    let source_fd = fds.get(fd_index as usize).ok_or_else(|| {
        IpcError::SharedSurface(format!(
            "missing Vulkan external memory FD at index {fd_index} (received {} FDs)",
            fds.len()
        ))
    })?;

    // Vulkan takes ownership of the imported FD upon successful vkAllocateMemory, so dup() first.
    let dup_fd = unsafe { libc::dup(source_fd.as_raw_fd()) };
    if dup_fd < 0 {
        return Err(IpcError::Io(std::io::Error::last_os_error()));
    }

    let hal_tex = {
        let Some(hal_device) = (unsafe { device.as_hal::<wgpu_hal::api::Vulkan>() }) else {
            unsafe { libc::close(dup_fd) };
            return Err(IpcError::SharedSurface(
                "wgpu::Device is not backed by Vulkan HAL".into(),
            ));
        };
        if !hal_device
            .enabled_device_extensions()
            .contains(&ash::khr::external_memory_fd::NAME)
        {
            unsafe { libc::close(dup_fd) };
            return Err(IpcError::SharedSurface(
                "Vulkan device does not enable VK_KHR_external_memory_fd".into(),
            ));
        }

        let raw_device = hal_device.raw_device();
        let vk_format = match format {
            SharedPixelFormat::Rgba8UnormSrgb => vk::Format::R8G8B8A8_UNORM,
        };

        let mut external_image_info = vk::ExternalMemoryImageCreateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::OPAQUE_FD);
        let image_info = vk::ImageCreateInfo::default()
            .push_next(&mut external_image_info)
            .flags(vk::ImageCreateFlags::MUTABLE_FORMAT)
            .image_type(vk::ImageType::TYPE_2D)
            .format(vk_format)
            .extent(vk::Extent3D {
                width,
                height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(
                vk::ImageUsageFlags::TRANSFER_SRC
                    | vk::ImageUsageFlags::TRANSFER_DST
                    | vk::ImageUsageFlags::SAMPLED
                    | vk::ImageUsageFlags::COLOR_ATTACHMENT,
            )
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED);

        let image = match unsafe { raw_device.create_image(&image_info, None) } {
            Ok(img) => img,
            Err(err) => {
                unsafe { libc::close(dup_fd) };
                return Err(IpcError::SharedSurface(format!(
                    "vkCreateImage (import) failed: {err}"
                )));
            }
        };

        let mut import_fd_info = vk::ImportMemoryFdInfoKHR::default()
            .handle_type(vk::ExternalMemoryHandleTypeFlags::OPAQUE_FD)
            .fd(dup_fd);
        let mut dedicated_info = vk::MemoryDedicatedAllocateInfo::default().image(image);
        let mut alloc_info = vk::MemoryAllocateInfo::default()
            .push_next(&mut import_fd_info)
            .allocation_size(allocation_size)
            .memory_type_index(memory_type_index);
        if dedicated {
            alloc_info = alloc_info.push_next(&mut dedicated_info);
        }

        let memory = match unsafe { raw_device.allocate_memory(&alloc_info, None) } {
            Ok(mem) => mem,
            Err(err) => {
                unsafe {
                    libc::close(dup_fd);
                    raw_device.destroy_image(image, None);
                }
                return Err(IpcError::SharedSurface(format!(
                    "vkAllocateMemory (import FD) failed: {err}"
                )));
            }
        };

        if let Err(err) = unsafe { raw_device.bind_image_memory(image, memory, 0) } {
            unsafe {
                raw_device.free_memory(memory, None);
                raw_device.destroy_image(image, None);
            }
            return Err(IpcError::SharedSurface(format!(
                "vkBindImageMemory (import) failed: {err}"
            )));
        }

        let hal_desc = build_hal_texture_desc(
            Some("hiraku_ipc_imported_vk_surface"),
            width,
            height,
            format,
        );
        unsafe {
            hal_device.texture_from_raw(
                image,
                &hal_desc,
                None,
                wgpu_hal::vulkan::TextureMemory::Dedicated(memory),
            )
        }
    };

    let desc = shared_texture_descriptor(
        Some("hiraku_ipc_imported_vk_surface"),
        width,
        height,
        format,
    );
    let texture = unsafe {
        device.create_texture_from_hal::<wgpu_hal::api::Vulkan>(
            hal_tex,
            &desc,
            wgpu::wgt::TextureUses::COPY_DST,
        )
    };

    Ok(ImportedSharedSurface {
        texture,
        width,
        height,
        format,
        backend: SharedSurfaceBackend::LinuxVulkanExternalFd,
        state: ImportBackendState::ZeroCopy,
    })
}

fn find_memory_type_index(
    props: &vk::PhysicalDeviceMemoryProperties,
    type_bits: u32,
    required_flags: vk::MemoryPropertyFlags,
) -> Option<u32> {
    for (idx, mem_ty) in props.memory_types_as_slice().iter().enumerate() {
        if (type_bits & (1u32 << idx)) != 0 && mem_ty.property_flags.contains(required_flags) {
            return Some(idx as u32);
        }
    }
    None
}

fn build_hal_texture_desc<'a>(
    label: Option<&'a str>,
    width: u32,
    height: u32,
    format: SharedPixelFormat,
) -> wgpu_hal::TextureDescriptor<'a> {
    wgpu_hal::TextureDescriptor {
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
        usage: wgpu::wgt::TextureUses::COPY_SRC
            | wgpu::wgt::TextureUses::COPY_DST
            | wgpu::wgt::TextureUses::RESOURCE
            | wgpu::wgt::TextureUses::COLOR_TARGET,
        memory_flags: wgpu_hal::MemoryFlags::empty(),
        view_formats: vec![format.view_format()],
    }
}
