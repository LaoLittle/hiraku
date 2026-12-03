# Reference Analysis: `LaoLittle/hiraku` for `Galaapk`

- **Repository**: `https://github.com/LaoLittle/hiraku` (Rust + Bevy `0.20`, `v0.1.6`, MIT/Apache-2.0, 19 workspace crates, 590 files).
- **Important Scope Clarification**: `hiraku` is a **ground-up visual novel runtime engine** (custom `.hks` script, `.hson` config, `.hdp` archive format) — it is **not** a KiriKiri2/XP3/NScripter/BGI porter or decryptor. Its high value to `Galaapk` lies in its **modern Android VN architecture, multi-touch UX, multi-volume packaging, structured diagnostics, and codec/VFS design**.

---

## 1. Repository Architecture Overview

| Crate / Area | Role in `hiraku` | Relevance to `Galaapk` |
| :--- | :--- | :--- |
| `hiraku_hdp` + `hiraku_cli` | Multi-volume zstd-chunked archive packer (`hdp-pack --volume-size`, `--bootstrap`), `hdp-list`, and per-file checksum `hdp-verify` | **High** — pattern for `>2 GiB` games (e.g. `病弱妹` 3.35 GiB) & post-export lossless integrity verification |
| `hiraku_app/src/touch.rs` + `hiraku_engine/src/input/multi_touch.rs` | Ordered per-window touch stream, focus/suspend touch cancellation, Two-Finger Tap, Three-Finger Press, 4-way Cardinal Swipes with dead-zone, Touch-Hold | **High** — direct blueprint for upgrading `krkr2_compat.tjs` mobile & RPG/SLG touch controls |
| `hiraku_engine/src/vfs/platform/android.rs` | Android JNI Storage Access Framework picker (`selectHdpPackage()`) streaming external packages via `OwnedFd` / `FileExt` (`pread`) | **High** — blueprint for external-storage / launcher-APK mode on Android 16 without hitting APK ZIP limits |
| `hiraku_errors/src/lib.rs` | Structured `Diagnostic { severity: Error\|Warning\|Advice, code, message, labels(source, span), notes, help }` | **Medium-High** — aligns cleanly with `galaapk/errors.py`, GUI Error Panel, and Crash Report Server |
| `hiraku_codec` + `hiraku_video` | WebCodecs-style async `AudioDecoder`/`VideoDecoder` with Android MediaCodec (`platform/android/`), Opus, Vorbis, AV1/VP9 | **Medium** — confirms arm64 Opus/Vorbis (`wuopus`/`wuvorbis`) & Android MediaCodec strategy for `krmovie`/`AlphaMovie` |
| `.github/workflows/android-release.yaml` | Automated `cargo ndk -t arm64-v8a -P 30 --link-libcxx-shared` CI build for `libhiraku_app.so` | **Medium** — clean CI pattern for building custom arm64 `krkrsdl2` / `libwuvorbis.so` / `libwuopus.so` templates |
| `hiraku_cli/src/i18n.rs` | `stamp` / `export` localization CSV workflow | **Low (Future)** — optional inspiration for future script translation/encoding tooling |

---

## 2. Concrete Recommendations to Adopt into `Galaapk`

### 1. Multi-Touch & Gesture State Machine (`krkr2_compat.tjs`)
From `hiraku_app/src/touch.rs` and `hiraku_engine/src/input/multi_touch.rs`:
- **Recognize multi-touch before click synthesis**: Track active contact count (`down`) in event order so a 2-finger tap or swipe **never** fires an accidental left-click advance on release.
- **Cancel touches on focus loss / suspend**: Mirror Hiraku's `WindowFocused(false)` / `AppLifecycle::Suspended` touch-cancel sweep so returning from Android app-switch never leaves a stuck "pressed" state in RPG/SLG HUDs.
- **Cardinal Swipe with Canvas-Height Dead-Zone**: Scale swipe threshold by canvas height and invalidate ambiguous direction changes without triggering clicks:
  - **2-Finger Tap** -> Right-click (menu / hide message box).
  - **3-Finger Press** -> Quick Menu (Save / Load / Config / RPG HUD toggle).
  - **Swipe Up / Down** -> Backlog (`onMouseWheel` up/down, matching `wheel="message"` in `病弱妹`) or hide UI.
  - **Touch-Hold** -> Skip / Fast-Forward toggle.

### 2. Multi-Volume / External Data & Integrity Verification (`krkr_exporter.py` & `pipeline.py`)
From `hiraku_cli` (`hdp-pack` / `hdp-verify`) and `hiraku_engine/src/vfs/platform/android.rs`:
- **Bootstrap vs. Bulk Data Separation**: For games `>2 GiB` (`E4001`, e.g., `病弱妹` 3.35 GiB), keep small bootstrap scripts (`startup.tjs`, `Override.tjs`, `galaapk_config.tjs`, fonts) in the base package/APK and keep multi-GB media (`voice.xp3`, `eventx.xp3`, `upgrade.xp3`) in external storage (via Android SAF / app-scoped external storage) or Mode B KRKR Package Export.
- **Post-Export Integrity Verification**: Add a lightweight verify pass (matching `hdp-verify` spirit) that confirms exported `.xp3` sizes/checksums match source files byte-for-byte (guaranteeing 100% lossless export).

### 3. Unified Structured Diagnostics (`galaapk/errors.py` & `detector.py`)
From `hiraku_errors/src/lib.rs`:
- Standardize diagnostic objects across detector, builder, exporter, and crash server with:
  - `severity` (`error` / `warning` / `advice`), `code` (`E1001`–`E5002`), `source` (archive/file/plugin name), `message`, `notes`, and `help` (actionable fix).
- Render `advice` vs `warning` vs `error` distinctly in `gui_app.py` so non-fatal notices (e.g., `extrans.dll` auto-fallback, excluded `.rar` backup) are visually distinct from hard blockers (`Hxv4`, `emoteplayer.dll`).

### 4. Arm64 Media & CI Pipeline (`templates/` & future NDK builds)
From `hiraku_codec` and `.github/workflows/android-release.yaml`:
- Standardize arm64-v8a native builds on **Android API 30+** (`-P 30`), shared `libc++_shared`, LTO + strip.
- For future `krmovie.dll` / `AlphaMovie.dll` and `wuopus.dll` (`病弱妹`) support, prefer Android **MediaCodec** + native arm64 Opus/Vorbis decoders over software-only fallbacks.

---

## 3. License & Direct-Reuse Inventory ("可以直接照搬的部分")

- **License**: Dual-licensed **`MIT OR Apache-2.0`** (`Copyright (c) 2026 LaoLittle`).
  - **100% permissive** for direct porting, copying, and commercial/open-source reuse into `Galaapk` (simply retain MIT attribution notice when porting code).
- **Prebuilt Releases (`v0.1.7`)**: Ships `hiraku-app-android-arm64.so` (and desktop binaries), which is a Bevy/Hiraku `.hdp`/`.hks` runtime — **NOT** directly usable as a KiriKiri2/XP3 template APK.
- **Directly Portable / Copy-Adaptable Code & Logic**:

| Source in `LaoLittle/hiraku` | Target in `Galaapk` | Direct Port Effort | What to Copy Directly |
| :--- | :--- | :---: | :--- |
| `hiraku_engine/src/input/stroke.rs` (`CardinalStroke`) | `galaapk/krkr2_compat.tjs` | **Trivial (~30 lines TJS2)** | Exact swipe threshold `canvas_height * (50.0 / 720.0)`, dominant-axis accumulation, reversal reset, and `compound` invalidation so aborted swipes never trigger clicks |
| `hiraku_engine/src/input/touch_hold.rs` (`TouchHold`) | `galaapk/krkr2_compat.tjs` | **Trivial (~40 lines TJS2)** | Exact tuned VN hold-to-skip constants (`DELAY = 0.2s`, `FILL = 0.5s`, `MOTION_SLOP = 0.008` UV) + `swallowed` pointer set so releasing long-press never fires a stray click |
| `hiraku_app/src/touch.rs` (`CanvasTouches`) | `galaapk/krkr2_compat.tjs` | **Trivial (~25 lines TJS2)** | Active touch map + cancel-all sweep on focus loss / Android suspend (`onDeactivate`) |
| `hiraku_engine/src/input/multi_touch.rs` (`Contacts`) | `galaapk/krkr2_compat.tjs` | **Small (~50 lines TJS2)** | Pre-picking 2-finger tap (right-click) & 3-finger press (quick menu) recognizer |
| `hiraku_errors/src/lib.rs` (`Diagnostic`) | `galaapk/errors.py` | **Trivial (~40 lines Python)** | `Severity(error/warning/advice)` + `code` + `source` + `message` + `notes` + `help` dataclass |
| `hiraku_cli/src/main.rs` (`HdpVerify`, `--bootstrap`) | `galaapk/krkr_exporter.py` | **Small (~50 lines Python)** | Post-export lossless SHA-256/size verification pass + bootstrap vs. bulk media separation for `>2 GiB` games |
| `.github/workflows/android-release.yaml` | `.github/workflows/` (future) | **Direct copy-adapt** | `arm64-v8a` Android API 30 (`-P 30`, `--link-libcxx-shared`, LTO + strip) CI release pipeline |

---

## 4. What NOT to Adopt
- **Do not** use `hiraku-app-android-arm64.so` as a KiriKiri runtime or attempt to transpile `.tjs`/`.ks` into Hiraku's `.hks` language — KiriKiri games (especially KAGEX RPGs like `病弱妹`) rely heavily on dynamic TJS2 classes, `Layer`, and `KAGWindow` internals that `krkrsdl2` / KiriKiriZ Android runtimes already execute natively.
