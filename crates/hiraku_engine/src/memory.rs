//! Host memory headroom and opt-in asset ownership diagnostics. The diagnostic
//! counters are not process RSS: GPU allocations and allocator retention require host tools.
use bevy::prelude::*;

#[cfg(any(target_os = "linux", target_os = "android", all(test, unix)))]
mod linux;
#[cfg(any(target_os = "linux", target_os = "android"))]
pub(crate) use linux::available_memory_bytes;

/// Estimate immediately available physical memory, in bytes (not swap).
#[cfg(target_vendor = "apple")]
pub(crate) fn available_memory_bytes() -> Option<u64> {
    use mach2::{mach_init::mach_host_self, mach_port::mach_port_deallocate, traps::current_task};

    // SAFETY: the output is a zero-initialized Mach statistics buffer (older
    // kernels may fill only a prefix); count is in integer_t units, not bytes.
    unsafe {
        let mut stats: libc::vm_statistics64 = std::mem::zeroed();
        let mut count = libc::HOST_VM_INFO64_COUNT;
        let host = mach_host_self();
        let result = libc::host_statistics64(
            host,
            libc::HOST_VM_INFO64,
            (&raw mut stats).cast(),
            &mut count,
        );
        mach_port_deallocate(current_task(), host);
        if result != libc::KERN_SUCCESS {
            return None;
        }
        // Free already includes speculative pages. Count inactive pages as
        // reclaimable, but not active, wired or compressed pages.
        let pages = u64::from(stats.free_count) + u64::from(stats.inactive_count);
        pages.checked_mul(mach2::vm_page_size::vm_kernel_page_size as u64)
    }
}

#[cfg(windows)]
pub(crate) fn available_memory_bytes() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: the buffer is writable and its size field matches its type.
    (unsafe { GlobalMemoryStatusEx(&mut status) } != 0).then_some(status.ullAvailPhys)
}

#[cfg(not(any(
    target_vendor = "apple",
    windows,
    target_os = "linux",
    target_os = "android"
)))]
pub(crate) fn available_memory_bytes() -> Option<u64> {
    None
}

#[derive(Resource)]
pub struct MemoryDiagnostics {
    pub enabled: bool,
    pub interval_seconds: f32,
}
impl Default for MemoryDiagnostics {
    fn default() -> Self {
        Self {
            enabled: std::env::var_os("HIRAKU_MEMORY_DIAGNOSTICS").is_some(),
            interval_seconds: 10.0,
        }
    }
}

fn estimated_gpu_bytes(image: &Image) -> usize {
    if !image
        .asset_usage
        .contains(bevy::asset::RenderAssetUsages::RENDER_WORLD)
    {
        return 0;
    }
    let desc = &image.texture_descriptor;
    let (bw, bh) = desc.format.block_dimensions();
    let Some(block_bytes) = desc.format.block_copy_size(None) else {
        return 0;
    };
    let blocks_x = desc.size.width.div_ceil(bw.max(1)) as usize;
    let blocks_y = desc.size.height.div_ceil(bh.max(1)) as usize;
    let layers = desc.size.depth_or_array_layers.max(1) as usize;
    blocks_x
        .saturating_mul(blocks_y)
        .saturating_mul(layers)
        .saturating_mul(block_bytes as usize)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn sample(
    config: Res<MemoryDiagnostics>,
    time: Res<Time>,
    mut elapsed: Local<f32>,
    images: Res<Assets<Image>>,
    atlas_sources: Option<Res<Assets<crate::scene::character_composite::source::AtlasSource>>>,
    assets: Res<AssetServer>,
    entities: Query<Entity>,
    dependencies: Res<crate::dependencies::ScriptDependencies>,
    archive: Option<Res<crate::vfs::HdpArchiveStore>>,
    runtime: Option<Res<crate::script::story::ScriptRuntimeState>>,
) {
    if !config.enabled {
        return;
    }
    *elapsed += time.delta_secs();
    if *elapsed < config.interval_seconds.max(1.0) {
        return;
    }
    *elapsed = 0.0;
    let mut allocations: Vec<_> = images
        .iter()
        .map(|(id, image)| {
            (
                id,
                image.data.as_ref().map_or(0, Vec::len),
                estimated_gpu_bytes(image),
            )
        })
        .collect();
    let total_cpu: usize = allocations.iter().map(|(_, cpu, _)| cpu).sum();
    let total_gpu: usize = allocations.iter().map(|(_, _, gpu)| gpu).sum();
    let atlas_cpu: usize = atlas_sources.as_ref().map_or(0, |sources| {
        sources
            .iter()
            .map(|(_, source)| source.0.data.as_ref().map_or(0, Vec::len))
            .sum()
    });
    allocations.sort_unstable_by_key(|(_, cpu, gpu)| std::cmp::Reverse((*cpu).max(*gpu)));
    let mib = |bytes: usize| bytes as f64 / (1024.0 * 1024.0);
    info!(target: "hiraku_memory", images = images.len(), image_cpu_mib = mib(total_cpu),
        image_gpu_mib = mib(total_gpu), atlas_cpu_mib = mib(atlas_cpu),
        hdp_compressed_mib = mib(archive.as_ref().map_or(0, |a| a.resident_bytes())),
        preloaded = dependencies.retained_images(), entities = entities.iter().count(),
        script = ?runtime.as_ref().and_then(|r| r.current_script.as_deref()), "memory sample");
    for (id, cpu, gpu) in allocations
        .into_iter()
        .filter(|(_, cpu, gpu)| (*cpu).max(*gpu) >= 16 * 1024 * 1024)
        .take(8)
    {
        info!(target: "hiraku_memory", cpu_mib = mib(cpu), gpu_mib = mib(gpu), path = ?assets.get_path(id), ?id, "large image");
    }
}
