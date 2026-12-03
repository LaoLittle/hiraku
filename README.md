# Hiraku Engine

Hiraku engine is a visual novel engine built on top of Rust and Bevy engine.

## Galaapk desktop packager

[Galaapk](Galaapk/README.md) packages a visual novel script as an Android APK using the Hiraku runtime.

## Android ARM64 build with the Mali Vulkan fix

On a Redmi device with Mali-G720, Vulkan returned `VK_ERROR_FRAGMENTED_POOL`
and wgpu-hal 30.0.1 aborted while allocating a descriptor set. This branch
contains a backport of [wgpu's descriptor pool recovery](https://github.com/gfx-rs/wgpu/pull/10264)
for wgpu-hal 30.0.1 and 30.0.2. The patched allocator can reset an empty pool
and directs new allocations away from fragmented pools with live sets.

From the repository root, use a POSIX shell with Python 3, Rust with the
`aarch64-linux-android` target, `cargo-ndk`, and Android NDK r30 configured.
The Android build tested on the device used Rust 1.100.1, Bevy 0.20.1 and
wgpu 30.0.2.

```sh
set -eu
mkdir -p target/android-mali
patch_dir="$(cd target/android-mali && pwd)"
archive="$patch_dir/wgpu-hal-30.0.2.crate"
curl -fL https://static.crates.io/crates/wgpu-hal/wgpu-hal-30.0.2.crate -o "$archive"
echo "a57452fe453658e141aafdb09de1028afa498805fab518238ddf372a518813ff  $archive" | sha256sum -c -
tar -xf "$archive" -C "$patch_dir"
hal_dir="$patch_dir/wgpu-hal-30.0.2"
python3 Galaapk/tools/patch_wgpu_hal_fragmented_pool.py "$hal_dir/src/vulkan/descriptor.rs"

cargo_patch="patch.crates-io.wgpu-hal.path='$hal_dir'"
cargo update --config "$cargo_patch" -p bevy --precise 0.20.1
cargo update --config "$cargo_patch" -p wgpu --precise 30.0.2
cargo ndk -t arm64-v8a -P 30 --link-libcxx-shared -o target/android-mali/jniLibs \
  build --config "$cargo_patch" --locked -p hiraku-app --profile app-release --lib
```

The output directory `target/android-mali/jniLibs/arm64-v8a` contains the native
runtime and the shared C++ runtime for packaging into an Android app.
