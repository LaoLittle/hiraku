# Hiraku Android Launcher

The Android launcher opens external HDP packages using Hiraku's native file-descriptor picker. It provides a local game library, Storage Access Framework import and direct mounting, and save archive import and export. Library scanning and HDP mounting run off the Android UI thread.

## Build

Install JDK 17 or newer, Gradle 8.11.1 or newer, Android SDK Platform 35, and an Android NDK. Add `aarch64-linux-android` to Rust and install `cargo-ndk`. Run these commands from the repository root.

```text
cargo ndk -t arm64-v8a -P 30 --link-libcxx-shared -o target/hiraku_build/android/jniLibs build --profile app-release -p hiraku-app --lib
gradle -p hiraku_app/android-launcher assembleDebug
```

The Android project looks for `arm64-v8a/libhiraku_app.so` and `libc++_shared.so` in that JNI directory. To build with a compatible existing library, pass `-PhirakuRuntimeDir=/path/to/jniLibs` to Gradle. Optional runtime assets can be supplied with `-PhirakuRuntimeAssetsDir=/path/to/assets`. Leave `main.hdp` out of the assets so the engine requests external package selection.

## Run

```text
adb install -r hiraku_app/android-launcher/app/build/outputs/apk/debug/app-debug.apk
adb shell am start -n org.galaku.hiraku.launcher/org.hiraku.hirakuandroid.MainActivity
```

Choose **Import game** in the library, or place an HDP in the application's external files directory and refresh the list. A device that already has a launcher signed with a different key requires an APK signed with its existing key to update in place.
