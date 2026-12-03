"""Apply the upstream Vulkan descriptor-pool recovery to wgpu-hal 30.0.1 or 30.0.2.

Context: some Vulkan drivers (notably Arm Mali) reject `vkAllocateDescriptorSets`
from a pool that has served a number of allocations, even though every set in the
pool shares one descriptor shape and the pool is not full. `vkFreeDescriptorSets`
does not restore the driver's budget; only `vkResetDescriptorPool` does. The spec
forbids that failure, but the driver returns it anyway.

wgpu-hal 30.0.1 and 30.0.2 treat the error as unreachable and abort the process.
Upstream fixed this in gfx-rs/wgpu#10264 (merged on trunk, not released in
30.0.2). This script ports that fix onto the allocator in both 30.0.x releases,
whose surrounding code differs slightly from trunk.

Usage:
    python tools/patch_wgpu_hal_fragmented_pool.py <path/to/descriptor.rs>
    python tools/patch_wgpu_hal_fragmented_pool.py --verify-only <path>

Exit codes: 0 patched or already patched, 1 source did not match, 2 verification failed.
"""
from __future__ import annotations

import re
import sys

POOL_STRUCT_OLD = """struct Pool {
    raw: vk::DescriptorPool,
    capacity: u32,
    available: u32,
}"""

POOL_STRUCT_NEW = """struct Pool {
    raw: vk::DescriptorPool,
    capacity: u32,
    available: u32,
    /// Set once the driver returned FRAGMENTED_POOL while the pool still had
    /// live sets. Such a pool stops serving allocations and is reset when it
    /// drains.
    fragmented: bool,
}"""

ALLOC_NEW = '''        let capacity_hint = bucket.allocated_sets;

        // Prefer smaller/older/fuller pools for new allocations to prevent
        // fragmentation and possibly fragmentation of hardware resources
        // (VK_ERROR_FRAGMENTATION)
        let mut candidate = bucket
            .pools
            .iter()
            .position(|pool| !pool.fragmented && pool.available != 0);

        let (raw, pool_index) = loop {
            let index = match candidate {
                Some(index) => index,
                None => bucket.create_pool(device, &key, capacity_hint)?.0,
            };
            let created_pool = candidate.is_none();

            let vk_info = vk::DescriptorSetAllocateInfo::default()
                .descriptor_pool(bucket.pools[index].raw)
                .set_layouts(core::slice::from_ref(&layout.raw));

            // VkDescriptorPoolCreateInfo guarantees that same-shaped sets in a
            // pool cannot fail due to fragmentation, but some drivers (e.g.
            // Mali) reject allocations anyway once a pool has served a number
            // of them; freeing does not help, only resetting does.
            // Recover instead of aborting. See
            // https://github.com/gfx-rs/wgpu/pull/10264
            match unsafe { device.allocate_descriptor_sets(&vk_info) } {
                Ok(sets) => break (sets[0], index),
                Err(
                    vk::Result::ERROR_FRAGMENTED_POOL
                    | vk::Result::ERROR_OUT_OF_POOL_MEMORY,
                ) => {
                    if created_pool {
                        let pool = bucket.pools.pop().unwrap();
                        bucket.available_sets -= pool.capacity;
                        unsafe { device.destroy_descriptor_pool(pool.raw, None) };
                        log::error!("descriptor set allocation from a fresh pool failed");
                        return Err(crate::DeviceError::OutOfMemory);
                    }

                    // Resetting implicitly frees every set, so only reset a
                    // pool with nothing live in it.
                    let pool = &bucket.pools[index];
                    if pool.available == pool.capacity {
                        let reset_result = unsafe {
                            device.reset_descriptor_pool(
                                pool.raw,
                                vk::DescriptorPoolResetFlags::empty(),
                            )
                        };
                        if reset_result.is_ok() {
                            match unsafe { device.allocate_descriptor_sets(&vk_info) } {
                                Ok(sets) => break (sets[0], index),
                                Err(
                                    vk::Result::ERROR_FRAGMENTED_POOL
                                    | vk::Result::ERROR_OUT_OF_POOL_MEMORY,
                                ) => {}
                                Err(err) => return Err(super::map_host_device_oom_err(err)),
                            }
                        }
                    }

                    let available = bucket.pools[index].available;
                    let capacity = bucket.pools[index].capacity;
                    bucket.pools[index].fragmented = true;
                    bucket.available_sets -= available;
                    log::debug!(
                        "Retiring fragmented descriptor pool ({available}/{capacity} sets free), retrying on another pool"
                    );
                    candidate = bucket
                        .pools
                        .iter()
                        .position(|pool| !pool.fragmented && pool.available != 0);
                }
                Err(err) => return Err(super::map_host_device_oom_err(err)),
            }
        };

        let pool = &mut bucket.pools[pool_index];
'''

FREE_OLD = """        pool.available += 1;
        bucket.available_sets += 1;
        bucket.allocated_sets -= 1;"""

FREE_NEW = """        pool.available += 1;

        if !pool.fragmented {
            bucket.available_sets += 1;
        } else if pool.available == pool.capacity {
            // A fragmented pool's free sets are unusable until it is reset, so
            // they do not count towards `available_sets`.
            let reset_result = unsafe {
                device.reset_descriptor_pool(pool.raw, vk::DescriptorPoolResetFlags::empty())
            };
            if reset_result.is_ok() {
                pool.fragmented = false;
                bucket.available_sets += pool.capacity;
            }
        }
        bucket.allocated_sets -= 1;"""

RETIRE_OLD = """        let pool = bucket.pools.last().unwrap();
        if pool.available == pool.capacity
            && bucket.available_sets - pool.capacity > pool.capacity / 4
        {
            let pool = bucket.pools.pop().unwrap();
            unsafe { device.destroy_descriptor_pool(pool.raw, None) };
            bucket.available_sets -= pool.capacity;
        }"""

RETIRE_NEW = """        let last = bucket.pools.last().unwrap();
        let last_available = last.available;
        let last_capacity = last.capacity;
        // Only a non-fragmented pool contributes its capacity.
        let last_contribution = if last.fragmented { 0 } else { last_capacity };
        if last_available == last_capacity
            && bucket.available_sets - last_contribution > last_capacity / 4
        {
            let pool = bucket.pools.pop().unwrap();
            unsafe { device.destroy_descriptor_pool(pool.raw, None) };
            bucket.available_sets -= last_contribution;
        }"""

CREATE_OLD = """    Ok(Pool {
        raw,
        capacity,
        available: capacity,
    })"""

CREATE_NEW = """    Ok(Pool {
        raw,
        capacity,
        available: capacity,
        fragmented: false,
    })"""


def already_patched(source: str) -> bool:
    return (
        "fragmented: bool" in source
        and "ERROR_FRAGMENTED_POOL) => unreachable!()" not in source
        and "ERROR_OUT_OF_POOL_MEMORY) => unreachable!()" not in source
    )


def apply_patch(source: str) -> str:
    text = source
    for old, new in (
        (POOL_STRUCT_OLD, POOL_STRUCT_NEW),
        (FREE_OLD, FREE_NEW),
        (RETIRE_OLD, RETIRE_NEW),
        (CREATE_OLD, CREATE_NEW),
    ):
        if old not in text:
            raise ValueError(f"expected source block not found: {old.splitlines()[0].strip()!r}")
        text = text.replace(old, new, 1)

    start = text.find(
        "        // Prefer smaller/older/fuller pools for new allocations to prevent"
    )
    end = text.find("        pool.available -= 1;", start if start != -1 else 0)
    if start == -1 or end == -1 or end < start:
        raise ValueError("alloc() allocation block not found")
    return text[:start] + ALLOC_NEW + text[end:]


def verify(text: str) -> list[str]:
    """Cheap structural checks: the file must still be brace-balanced and panic-free."""
    problems = []
    if "ERROR_FRAGMENTED_POOL) => unreachable!()" in text:
        problems.append("FRAGMENTED_POOL panic path survived")
    if "ERROR_OUT_OF_POOL_MEMORY) => unreachable!()" in text:
        problems.append("OUT_OF_POOL_MEMORY panic path survived")
    if text.count("fragmented: bool") != 1:
        problems.append("fragmented field is not declared exactly once")

    stripped = re.sub(r"//[^\n]*", "", text)
    stripped = re.sub(r'"(\\.|[^"\\])*"', '""', stripped)
    for opener, closer, name in (("{", "}", "braces"), ("(", ")", "parens"), ("[", "]", "brackets")):
        delta = stripped.count(opener) - stripped.count(closer)
        if delta:
            problems.append(f"{name} unbalanced by {delta}")
    if stripped.count("loop {") != 1:
        problems.append("retry loop is not exactly one")
    return problems


def main(argv: list[str]) -> int:
    args = [arg for arg in argv[1:] if not arg.startswith("--")]
    verify_only = "--verify-only" in argv[1:]
    if len(args) != 1:
        print(__doc__.strip().splitlines()[-1], file=sys.stderr)
        return 2

    path = args[0]
    with open(path, encoding="utf-8", newline="") as stream:
        source = stream.read()

    # The crates.io tarball ships CRLF line endings; match on LF and restore after.
    crlf = "\r\n" in source
    source = source.replace("\r\n", "\n")

    if already_patched(source):
        print(f"already patched: {path}")
        return 0 if not verify(source) else 2

    try:
        patched = apply_patch(source)
    except ValueError as exc:
        print(f"cannot patch {path}: {exc}", file=sys.stderr)
        return 1

    problems = verify(patched)
    if problems:
        for problem in problems:
            print(f"verification failed: {problem}", file=sys.stderr)
        return 2
    if verify_only:
        print(f"patch would apply cleanly: {path}")
        return 0

    if crlf:
        patched = patched.replace("\n", "\r\n")
    with open(path, "w", encoding="utf-8", newline="") as stream:
        stream.write(patched)
    print(f"patched: {path}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
