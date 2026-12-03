# Galaapk

Galaapk 是使用 Hiraku 运行时的 Windows 桌面打包器。当前预览版可从 KiriKiri/KAG、NScripter、Artemis 和 Softpal 工程选取首个含对话的场景，生成线性对话 APK。

在本目录运行以下命令。准备 Android 模板时，先按[运行库构建说明](../README.md#android-arm64-build-with-the-mali-vulkan-fix)编译 ARM64 原生库，再按[模板构建说明](docs/hiraku-apk-demo.md)生成 `templates/hiraku.apk`。Python 环境需包含 Tkinter、Pillow 和 cryptography。打包 Windows 可执行文件还需 PyInstaller。

```powershell
python gui_app.py
python build_apk.py examples/hiraku-demo --output output/Galaapk-demo.apk --package org.galaapk.hirakudemo --name Galaapk
python build_exe.py --include-templates
```

首次导出 APK 时，程序会在本机生成签名密钥。Windows 构建会将本机 keystore 一并打入 EXE，请使用适合该分发场景的密钥。
