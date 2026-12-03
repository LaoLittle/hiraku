# Hiraku APK 演示版

转换入口统一产出 APK。KiriKiri/KAG、NScripter、Artemis 和 Softpal 共用 Hiraku 后端，首版选择第一个含对话的脚本场景，转译为线性对话，并将脚本、对话 UI 和转译摘要内嵌到 APK。摘要位于 `assets/galaapk-hiraku.json`。RPG 转换暂缓。立绘、背景、音频、分支、存档和原作启动流程待接入。

## 生成 demo

项目根目录下运行以下命令。生成的安装包使用 Android 11 及以上版本、ARM64 和 Vulkan。

```powershell
python build_apk.py examples/hiraku-demo --output output/hiraku-demo-mali.apk --package org.galaapk.hirakudemo.mali --name "Galaapk Hiraku Demo (Mali)"
```

默认模板 `templates/hiraku.apk` 已切换到补丁版。构建 Android 启动壳使用 JDK 17 或 21、Gradle 8.14.4 和 Android SDK 35。将补丁版 ARM64 `libhiraku_app.so` 和配套的 NDK `libc++_shared.so` 放在 `templates/hiraku-android/build/runtime/arm64-v8a/`，将 Hiraku 双许可证放到 `templates/hiraku-android/build/runtime-assets/licenses/hiraku/`。要复现原版崩溃，可使用留存的 `output/hiraku-demo.apk`。[Hiraku v0.1.7 发布件](https://github.com/LaoLittle/hiraku/releases/tag/v0.1.7)

```powershell
gradle -p templates/hiraku-android assembleRelease
Copy-Item templates/hiraku-android/build/outputs/apk/release/hiraku-android-release-unsigned.apk templates/hiraku.apk
```

## 2026-12-04 真机结果

- APK v2 签名和 ZIP 16 KiB 对齐通过。MCP 安装并启动 Android GameActivity，Hiraku 日志记录启动脚本为 `hdp://main.hdp/startup.hks`。
- Redmi 2407FRK8EC、Android 16、Mali-G720 Immortalis MC12。冷启动后约 1.5 秒，Vulkan 描述符分配进入 `ERROR_FRAGMENTED_POOL` 分支，Hiraku 的 `wgpu-hal 30.0.1` 在 `descriptor.rs:208` 触发 panic，进程收到 SIGABRT。补齐原生对话 UI 后复测仍复现。三句对话的显示和触控推进待验收。[wgpu-hal 对应分支](https://github.com/gfx-rs/wgpu/blob/v30.0.1/wgpu-hal/src/vulkan/descriptor.rs#L198-L210)
- 可选择在另一台 ARM64 Android Vulkan 设备上复测当前包，或以此手机为目标，先维护和重编 Hiraku 的 Android 运行库。

### ERROR_FRAGMENTED_POOL 定位（2026-12-04）

这台真机在 Vulkan 描述符池分配时触发崩溃。准备在 Hiraku 依赖的 wgpu-hal 中回移恢复逻辑。

| 层 | 位置 | 判定 |
| --- | --- | --- |
| Mali Vulkan 驱动 | `vkAllocateDescriptorSets` 返回 `VK_ERROR_FRAGMENTED_POOL`（-12） | wgpu 上游在另一款 Mali GPU 上定位到驱动的描述符池预算问题 |
| wgpu-hal 30.0.1 / 30.0.2 | `wgpu-hal/src/vulkan/descriptor.rs:208` 的 `unreachable!()` | 崩溃点：可恢复错误被写成 panic |
| Bevy 0.20 → Hiraku | `bevy = "0.20"` → `wgpu = "30"`；每 sprite 一份 material | 仅决定撞上时机，用法无错 |

wgpu 使用同形状集合的池。上游在 Mali-G76 测得峰值仅 4/64 个集合，每 129 次分配就出现一次失败。释放集合未恢复预算，重置池可以恢复。这台 Mali-G720 的日志确认了相同的错误分支，驱动内部的预算行为尚未单独测量。[上游修复 PR #10264](https://github.com/gfx-rs/wgpu/pull/10264)

版本对照（逐 tag 核对源码）：v30.0.1 与 v30.0.2 均保留 `unreachable!()`；上游 trunk 的 PR #10264 改为"清空池 reset 重试 / 标记 fragmented 换池"，只在 `## Unreleased`，未随 30.0.2 发布。当前 `templates/hiraku-android/build/runtime/arm64-v8a/libhiraku_app.so` 内含 `wgpu-hal-30.0.1` 路径 13 处与 `vkFreeDescriptorSets error` panic 串，确认是会 abort 的那一版。

本地回移脚本为 `tools/patch_wgpu_hal_fragmented_pool.py`。已检查 crates.io 发布的 30.0.1 和 30.0.2。分配遇到该错误时，空池可尝试重置，仍有活跃集合的池停止接收新分配，由另一池继续服务。

### 补丁版构建参数

Hiraku 源码固定到 v0.1.7 的 `b85ee8a894438a98f1f0320b5aeb36b1bcf46250`。依赖解析为 Bevy 0.20.1、wgpu 30.0.2，Cargo 通过 `[patch.crates-io]` 指向已回移补丁的本地 wgpu-hal 30.0.2。交叉编译使用 Rust 1.100.1、Android NDK r30、ARM64、API 30。

Gradle 可用 `-PhirakuRuntimeDir` 指定另一个 JNI 目录（包含 `arm64-v8a/libhiraku_app.so` 和对应 NDK 的 `libc++_shared.so`），并用 `-PhirakuRuntimeAssetsDir` 指定配套许可证和运行库记录。补丁版使用独立包名，以便在同一台设备上和原版对照。

### 补丁版真机复测

- 在同一台 Redmi 2407FRK8EC 上通过两次冷启动。两次日志都确认使用 Mali-G720 的 Vulkan 并加载内嵌启动脚本。第一次启动后 MCP 观察 50 秒，进程和前台 Activity 正常。重新启动后也观察到新的进程持续运行，未再观察到原先的描述符池崩溃。
- 门卫放行的截图确认横屏显示第一句英文，通过点击 `Next` 进入第二句。再次点击后的截图仍是第二句。第三句已核对存在于 APK 内的脚本中，后续复测因 ADB 断开待继续。
- APK v2 签名、16 KiB ZIP 对齐和 Hiraku ELF 的 16 KiB LOAD 对齐已检查。实机页大小为 4 KiB。使用默认模板和相同参数重新打包，得到与已安装 APK 相同的 SHA-256 `152a47b3c76c90ac967a8a45646eaaa97666e29c749b72b074027102f84e482e`。

### Windows 主程序部署

已用 `python build_exe.py --include-templates` 的单文件方式部署到 `dist/GALArespawn.exe`。已校验 EXE 内嵌的 Hiraku 模板与项目修复版一致。候选 EXE 和发布位置的 EXE 都通过了 `--smoke-test`，该检查会初始化桌面界面，用主程序配置将临时 NScripter 脚本转换成 APK，并检查内嵌的 Hiraku 原生库和脚本内容。

旧 EXE 备份位于 `dist/backup/GALArespawn-before-hiraku-20261204-032333.exe`。
