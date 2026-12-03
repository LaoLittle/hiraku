from __future__ import annotations

import io
import re
import tarfile
import tempfile
import unittest
import urllib.request
from pathlib import Path

from tools.patch_wgpu_hal_fragmented_pool import (
    already_patched,
    apply_patch,
    verify,
)

ROOT = Path(__file__).resolve().parents[1]
LOCAL_COPY = ROOT / ".cache/wgpu-patch-check/crates-io-descriptor.rs"


def _published_source(version: str = "30.0.1") -> str | None:
    """Prefer the cached crates.io tarball member; fall back to a download."""
    if version == "30.0.1" and LOCAL_COPY.is_file():
        with LOCAL_COPY.open(encoding="utf-8", newline="") as stream:
            return stream.read()
    name = f"wgpu-hal-{version}.crate"
    cached_crate = ROOT / ".cache" / name
    if cached_crate.is_file():
        raw = cached_crate.read_bytes()
    else:
        url = f"https://static.crates.io/crates/wgpu-hal/{name}"
        try:
            with urllib.request.urlopen(url, timeout=15) as response:
                raw = response.read()
        except OSError:
            return None
    member_path = f"wgpu-hal-{version}/src/vulkan/descriptor.rs"
    with tarfile.open(fileobj=io.BytesIO(raw), mode="r:gz") as archive:
        with archive.extractfile(member_path) as stream:
            return stream.read().decode("utf-8")


def _function(source: str, name: str) -> str:
    start = source.find(name)
    if start < 0:
        return ""
    brace = source.find("{", start)
    depth = 0
    for index in range(brace, len(source)):
        if source[index] == "{":
            depth += 1
        elif source[index] == "}":
            depth -= 1
            if depth == 0:
                return source[start:index + 1]
    return source[start:]


def _structure(source: str, name: str) -> list[str]:
    """Comment-free, whitespace-normalised lines, for comparing control flow."""
    return [
        re.sub(r"\s+", " ", re.sub(r"//.*", "", line)).strip()
        for line in _function(source, name).splitlines()
        if re.sub(r"//.*", "", line).strip()
    ]


class FragmentedPoolPatchTest(unittest.TestCase):
    """The Android SIGABRT came from wgpu-hal turning a recoverable VkResult into a panic."""

    def setUp(self) -> None:
        source = _published_source()
        if source is None:
            self.skipTest("wgpu-hal 30.0.1 source is unavailable offline")
        self.source = source.replace("\r\n", "\n")

    def test_published_crate_still_panics_on_pool_exhaustion(self) -> None:
        # Guards the premise: if upstream already stopped panicking, the patch is obsolete.
        self.assertIn("ERROR_FRAGMENTED_POOL) => unreachable!()", self.source)
        self.assertIn("ERROR_OUT_OF_POOL_MEMORY) => unreachable!()", self.source)

    def test_patch_removes_both_panic_paths_and_keeps_the_file_balanced(self) -> None:
        patched = apply_patch(self.source)
        self.assertEqual(verify(patched), [])
        self.assertNotIn("unreachable!()", patched)
        self.assertEqual(patched.count("fragmented: bool"), 1)
        # Both VkResults must now reach the recovery arm.
        recovery = re.search(
            r"Err\(\s*vk::Result::ERROR_FRAGMENTED_POOL\s*\| vk::Result::ERROR_OUT_OF_POOL_MEMORY,\s*\)",
            patched,
        )
        self.assertIsNotNone(recovery)

    def test_recovery_resets_only_drained_pools_and_reuses_the_budget(self) -> None:
        patched = apply_patch(self.source)
        alloc = _function(patched, "pub unsafe fn alloc")
        self.assertIn("if pool.available == pool.capacity", alloc)
        self.assertIn("reset_descriptor_pool", alloc)
        self.assertIn("bucket.pools[index].fragmented = true", alloc)
        # A fresh pool that cannot serve one set is destroyed rather than leaked.
        self.assertIn("if created_pool", alloc)
        self.assertIn("crate::DeviceError::OutOfMemory", alloc)

        free = _function(patched, "pub unsafe fn free")
        self.assertIn("if !pool.fragmented", free)
        self.assertIn("pool.fragmented = false", free)
        # Retiring a pool must not credit capacity that was never usable.
        self.assertIn("last_contribution", free)

    def test_patch_is_idempotent_and_preserves_crlf(self) -> None:
        crlf_source = self.source.replace("\n", "\r\n")
        with tempfile.TemporaryDirectory() as folder:
            target = Path(folder) / "descriptor.rs"
            target.write_text(crlf_source, encoding="utf-8", newline="")
            from tools.patch_wgpu_hal_fragmented_pool import main

            self.assertEqual(main(["patch", str(target)]), 0)
            once = target.read_bytes()
            self.assertIn(b"\r\n", once)
            self.assertNotIn(b"\n\n\n", once.replace(b"\r\n", b"\n"))
            self.assertTrue(already_patched(once.decode("utf-8")))
            self.assertEqual(main(["patch", str(target)]), 0)
            self.assertEqual(target.read_bytes(), once)

    def test_patch_applies_to_android_rebuild_version(self) -> None:
        source = _published_source("30.0.2")
        if source is None:
            self.skipTest("wgpu-hal 30.0.2 source is unavailable offline")
        patched = apply_patch(source.replace("\r\n", "\n"))
        self.assertEqual(verify(patched), [])
        self.assertTrue(already_patched(patched))

    def test_refuses_a_file_it_does_not_recognise(self) -> None:
        with self.assertRaises(ValueError):
            apply_patch("fn unrelated() {}\n")


if __name__ == "__main__":
    unittest.main()
