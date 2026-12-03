# GALArespawn Game Compatibility Matrix & `病弱妹` Deep-Dive

> Audited directly against `f:\gal` (read-only binary & archive inspection).

---

## 1. Engine Distribution Across `f:\gal`

Out of 58 top-level game directories in `f:\gal` (excluding `.verysync` and standalone `.7z` files):

| Engine | Count | Representative Titles | Mobile Porting Feasibility |
| :--- | :---: | :--- | :--- |
| **KiriKiri2 / KiriKiriZ** | **15** | `の23女324`, `有女生活`, `神嫁`, `夜羊`, `帰宅少女の誘い方`, `病弱妹`, `星光咖啡馆与死神之蝶`, `终焉之花` | **High (Plain)** / **Needs Pre-Decryption (Encrypted/Hxv4)** |
| **BGI / Ethornell** | 3 | `樱之诗`, `巧可甜恋`, `ラブピカルポッピー！` | Low (Windows-native engine; requires Winlator/ExaGear or engine reimplementation) |
| **Artemis Engine** | 2 | `保健室步兵`, `樱之刻` | Medium (Tyranor / Artemis Android runtime supports unpacked `.pfs`) |
| **Unity (Windows PC)** | 2 | `恶作剧电车`, `小小老师` | Low-Medium (Mono `Assembly-CSharp.dll`; requires Unity Android export or PC emulator) |
| **YU-RIS** | 2 | `uninalia`, `妹がエロゲー声優だったんだが` | Low (No native open-source arm64 Android runtime) |
| **NScripter / ONScripter** | 1 | `水仙` | **High** (ONScripter-Jh / ONScripter-Plus Android runtime, GBK supported) |
| **SiglusEngine** | 1 | `秘密的秘密` | Low (Windows DirectX engine; no open-source arm64 runtime) |
| **CatSystem2** | 1 | `尚有佳蜜伴恋心` | Low |
| **AdvHD / WillPlus** | 1 | `のーぶる・バトラー` | Low |
| **Unextracted Archives / Other** | ~30 | `.rar`/`.7z`/`.zip`-only folders, Entis GLS (`.noa`), Softpal (`.pac`), etc. | Must extract archives first; exclude `.rar`/`.zip`/`.7z` backups during packaging |

### KiriKiri2 / KiriKiriZ XP3 Protection Breakdown (`f:\gal`)

| Protection Type | Count | Titles | Action Required Before Android Packaging |
| :--- | :---: | :--- | :--- |
| **Plain (Unencrypted)** | 5 | `の23女324`, `有女生活`, `神嫁`, `夜羊`, `others` | Ready for direct `krkrsdl2` APK & KRKR export |
| **Standard XP3 Encrypted (`0x80000000`, plaintext filenames)** | 6 | `帰宅少女の誘い方`, `clover days`, `公園いたずらシミュレータ`, `妹妹宠物 ～premo`, `妹抱`, `心跳摄影` | Decrypt XP3 via `GARBro` / `KrkrExtract` before repacking |
| **KiriKiriZ `Hxv4` (Encrypted Index + Obfuscated Filenames)** | 1 | `病弱妹` | **Hard Blocker**: Must decrypt `Hxv4` + strip `.sig` checks before packaging |
| **Custom KrkrZ Chunks / Magic** | 3 | `星光咖啡馆与死神之蝶` (`yuz:`), `终焉之花` (`hnfn`), `霞流宝石心` (custom) | Engine-specific extractor required (`yuz:` / `hnfn`) |

---

## 2. Deep-Dive: `f:\gal\病弱妹` (*Sickly Days* / 痴情哥哥与病弱妹妹的乡间生活)

### 2.1 Binary & Archive Profile
- **Executable**: `sickly_days.exe` — **32-bit x86 KiriKiriZ** (`Kirikiri Z Project Contributors`, 4.37 MB) + `steam_api.dll` (Goldberg Steam Emu in `Settings/`).
- **Hook DLL**: `version.dll` (94 KB, x86) — `KirikiriTools` (`TVPXP3Archive` / `TVPXP3ArchiveStream` hook) used on Windows to bypass `.sig` signature verification and load `upgrade.xp3`.
- **Config (`sickly_days.cf`)**:
  - `datapath="$(appdatapath)/SisterPosition/sickly_days"`
  - `vomstyle="layer"`, `wheel="message"`
- **Backup Bloat Warning**: Contains a **3.21 GB** archive `AVG痴情哥哥与病弱妹妹的乡间生活-...rar` in the game root. **Packagers MUST exclude `*.rar`, `*.zip`, `*.7z` from copying/bundling.**
- **XP3 Archives (6 files, ~3.50 GB total, 11,463 entries, 11,457 encrypted)**:

| Archive | Size | Entries | Encrypted (`0x80000000`) | Index Format |
| :--- | ---: | ---: | ---: | :--- |
| `data.xp3` (+ `.sig`) | 1,021 MB | 1,409 | 1,408 | `Hxv4` |
| `upgrade.xp3` | 1,475 MB | 6,070 | 6,069 | `Hxv4` |
| `eventx.xp3` | 605 MB | 1,524 | 1,523 | `Hxv4` |
| `voice.xp3` (+ `.sig`) | 189 MB | 1,458 | 1,457 | `Hxv4` |
| `patch_append1.xp3` | 134 MB | 792 | 791 | `Hxv4` |
| `patch_append1_evx.xp3` | 75 MB | 210 | 209 | `Hxv4` |

- **Encryption & Signatures**:
  - Every XP3 starts its index with an `Hxv4` chunk (14 bytes pointing to an encrypted filename/directory table). All filenames in `File/info` chunks are obfuscated to sequential CJK codepoints (`倀`, `倁`, `倂`, `倃`, ... = `U+5000+`), except `startup.tjs` in `data.xp3` (which is still payload-encrypted).
  - Every DLL in `plugin/`, `sickly_days.exe`, `data.xp3`, and `voice.xp3` has a 212-byte `.sig` cryptographic signature file.

### 2.2 RPG / SLG Mechanics & Save Architecture (Verified from `0/remote/`)
Inspecting `datasc.ksd` (zlib + UTF-16LE), `datasu.ksd` (zlib + UTF-16LE), and `data_anchor.ksd` (`TJS/4s0` binary serialization):
- **Core Loop**: KAGEX / WorldExtension (`envPlayer`) driving an interactive daily RPG/SLG loop (`gameloop.txt*interact`, `bsis_main_*.txt`, `bsis_ev_*.txt`, `bsis_sx_*.txt`, `bsis_rf_*.txt`).
- **RPG State Attributes** (present in `bookMarkIndex[*].Info`):
  - `tier` (progression tier, e.g. `0` -> `4`)
  - `curhp` / `maxhp` (stamina / health, e.g. `83 / 297`, `44 / 302`)
  - `daysleft` (remaining days countdown, e.g. `5`, `4`, `3`, `2`)
  - `happiness` (affection / mood stat, e.g. `5` -> `400`)
  - `rpgview` (`1` = RPG/SLG HUD & interactive map/action mode active)
- **Save Serialization**:
  - System/user vars (`datasc.ksd`, `datasu.ksd`): KiriKiri mode `0x02` (zlib-compressed UTF-16LE TJS2 dict).
  - Quick/anchor save (`data_anchor.ksd`): `TJS/4s0\0` **binary TJS2 struct format** (from KiriKiriZ / `PackinOne.dll`). Android runtime MUST support `TJS/4s0` binary `saveStruct` / `loadStruct` or fall back to text mode.
- **Text Encoding & Multi-Language Fonts**:
  - Script/save text is **UTF-16LE** (multi-language `languageType`: `0`=EN, `1`=JP `源ノ角ゴシックB`, `2`=SC `思源黑体B`, `3`=TC `思源黑體B`, `4`=KR `본고딕B`).
  - No Shift-JIS/GBK mojibake in `病弱妹` itself, **provided** the Android build bundles a CJK bold sans-serif font (e.g., Noto Sans CJK / Source Han Sans) mapped to `思源黑体B` / `源ノ角ゴシックB`.

### 2.3 Plugin Inventory (`plugin/*.dll` — 27 Win32 x86 DLLs) & Android Blockers

| Category | Plugins | Android Compatibility & Required Action |
| :--- | :--- | :--- |
| **P0 Hard Native Blockers** | `emoteplayer.dll`, `psbfile.dll`, `psd.dll` | **E-mote Live2D-style motion (`.psb`) & layered `.psd` sprites.** `krkrsdl2` does NOT include closed-source M2 `emoteplayer`. **Standalone APK**: requires either an arm64-compatible Kirikiroid2/KiriKiriZ fork with `psb`/`psd` plugins OR static sprite fallback (loses E-mote motion). |
| **P0 Audio Codecs** | `wuopus.dll`, `wuvorbis.dll`, `wfBasicEffect.dll`, `wfTypicalDSP.dll`, `getSample.dll` | Official `krkrsdl2.apk` lacks `wuvorbis` & `wuopus`. Must use an arm64 runtime built with **Ogg Vorbis + Opus** decoders (or transcode Opus/Vorbis only if lossless PCM/FLAC/OGG is supported by chosen runtime). `getSample.dll` (lip-sync) needs a safe TJS stub if absent. |
| **P1 Engine Extensions** | `KAGParserEx.dll`, `kagexopt.dll`, `PackinOne.dll`, `k2compat.dll`, `extNagano.dll`, `json.dll`, `lzfs.dll` | `KAGParserEx` + `PackinOne` (`fstat`, `saveStruct`, `scriptsEx`) + `json` are heavily used by KAGEX RPG scripts. Pure-TJS2 shims in `krkr2_compat.tjs` can cover `json`, `fstat`, `KAGParserEx` basics, and `k2compat`, while `extNagano`/`lzfs` require checking exact calls after `Hxv4` extraction. |
| **P1 Rendering / Video** | `AlphaMovie.dll`, `krmovie.dll`, `layerExDraw.dll`, `textrender.dll`, `extrans.dll`, `DrawDeviceD2Dm.dll` | `extrans.dll` transitions must gracefully fall back to `crossfade`. `DrawDeviceD2Dm` is Windows Direct2D (ignored on SDL2/GLES). `layerExDraw` / `AlphaMovie` need arm64 plugin or graceful no-op/fallback. |
| **P2 Win32 / Steam Stubs** | `krkrsteam.dll`, `win32dialog.dll`, `win32ole.dll`, `windowEx.dll`, `menu.dll`, `gamepad.dll`, `getLangName.dll` | **Must be stubbed in `krkr2_compat.tjs`** (`Plugins.link` intercept returning safe mock classes, e.g. `Steam` achievements no-op, `getLangName` returning `"zh_CN"`/`"ja_JP"`). |

### 2.4 Summary: Exact Blockers for `病弱妹` on Android
1. **Archive Encryption (`E2001`)**: `Hxv4` encrypted XP3s cannot be mounted by `krkrsdl2` or stock Kirikiroid2. Must be decrypted/unpacked on PC first (using `GARBro` / `KrkrExtract` with `sickly_days.exe` hook) into unencrypted XP3 or loose files.
2. **Closed-Source E-mote (`E3001`)**: `emoteplayer.dll` + `psbfile.dll` + `psd.dll` are Windows x86 binaries with no open-source arm64 equivalent in `krkrsdl2`. For full E-mote fidelity, target **KRKR Package Export** (for a runtime with E-mote/PSB support) or provide a pre-check warning before standalone APK build.
3. **Opus & Vorbis Audio (`E3002`)**: Requires arm64 `wuvorbis` + `wuopus` support in the Android runtime.
4. **APK Size Limit (`E4001`)**: Uncompressed game data is **3.50 GB** (exceeds Android 2 GB / 4 GB ZIP/APK limits if packed raw without ZIP64/OBB or split archives). Needs **KRKR Package Export** (external storage) or **APK + OBB / external data directory** mode.
5. **Steam / Win32 Plugins (`E3003`)**: `krkrsteam.dll`, `menu.dll`, `windowEx.dll`, `win32dialog.dll` must be cleanly stubbed so RPG screens never throw `Plugins.link` errors.

---

## 3. Other Representative Games Inspected

| Game | Engine | Archive / Encryption | Script Encoding | Key Compatibility Findings |
| :--- | :--- | :--- | :--- | :--- |
| **`帰宅少女の誘い方`** | KiriKiri2 | `data.xp3` (1,194 files, **1,193 encrypted** `0x80000000`, plaintext names), `patch.xp3` (145 files, **plain**), `plugin.xp3` (26 DLLs, plain) | **UTF-16LE (BOM)** (`Config.tjs`, `macro.ks`, `Menus.tjs`) | Standard KiriKiri2 encryption (not `Hxv4`). Decrypting `data.xp3` + merging `patch.xp3` + stubbing `plugin.xp3` (`addFont`, `extrans`, `fstat`, `json`, `saveStruct`, `wuvorbis`, `krflash`, `win32ole`) makes it **fully portable** to `krkrsdl2` APK & KRKR export (~410 MB). Also exclude `帰宅少女の誘い方.rar` (148 MB). |
| **`水仙` (Narcissu Side 2nd)** | NScripter / ONScripter | `arc.nsa` (243 MB), `nscript.dat` (993 KB, XOR `0x84`), `nar01.mpg` (84 MB MPEG-1) | **GBK** (Simplified Chinese, `caption "「Ｎａｒｃｉｓｓｕ」 -SIDE 2nd- 简体中文版"`) | **Directly portable** to ONScripter-Jh / ONScripter-Plus Android runtime. Requires GBK font (`default.ttf`) and MPEG-1/video playback fallback. Exclude `水仙.7z` (268 MB). |
| **`恶作剧电车`** | Unity (x64, MonoBleedingEdge) | `sharedassets0.assets` + `.resS` (~130 MB), `Managed/Assembly-CSharp.dll`, `DOTween.dll` | UTF-8 (Unity assets) | Windows-only Unity player (`UnityPlayer.dll`). Cannot run on KiriKiri/ONS runtime; detector should classify as `Unity (PC)` and advise Winlator/PC-emulator or Unity Android rebuild. Exclude `恶作剧电车PC_解除.rar`. |
| **`保健室步兵`** | Artemis Engine | `root.pfs` + `.000`/`.001`/`.002` (~1.97 GB), `movie/op89dw9ab3.dat` (137 MB), `pfs_upk.exe` | UTF-8 (Artemis Lua/AST) | Detector should classify as `Artemis Engine` (supported via Tyranor / Artemis Android package export; not `krkrsdl2` APK). Exclude `保健室步兵.zip` (2.11 GB). |
| **`樱之诗`** | BGI / Ethornell | `data*.arc` (58 files), `BGI.exe`, `WenQuanYi.ttf`, `补丁/樱之诗-全线汉化/sakura_full_patch.pac` + `uif_config.json` | GBK/UTF-8 (via UIF hook) | Windows-only BGI engine; detector should classify as `BGI/Ethornell` and report unsupported for direct APK conversion with clear guidance. |

---

## 4. Actionable Engineering Checklist

### A. PC-to-Mobile Controls (`krkr2_compat.tjs` & Mobile Config)
- **Standard ADV Mode**:
  - Single tap = Left click (advance text / select choice).
  - Two-finger tap or Android `Back` key = Right click (open menu / hide message box).
  - Long press = Skip / Fast-forward toggle.
  - Landscape orientation lock (`sensorLandscape` / `SDL_IOS_ORIENTATIONS`).
- **RPG / SLG Enhanced Mode (for `病弱妹` and interactive KAGEX games)**:
  - **Hover-before-Click / Touch-Hover Emulation**: RPG HUD buttons, map hotspots, and stat tooltips rely on `onMouseMove` / `onMouseEnter` hover states before `onMouseDown`. Dispatch synthetic `onMouseMove(x, y)` immediately prior to `onMouseDown` on touch.
  - **Draggable / Precision Hit Targets**: Preserve exact 1:1 native coordinate mapping (`keepOriginalAspect = true`, letterboxed) so RPG clickable regions (`rpgview`) never misalign.
  - **Virtual Quick-Menu Bar**: Since Win32 `menu.dll` top menu bar is unavailable on Android, expose a subtle edge-swipe / floating corner button for Quick Save, Quick Load, Config, Log, and Right-Click.
  - **Scroll Wheel Emulation**: Map two-finger vertical swipe to `onMouseWheel` (`wheel="message"` in `sickly_days.cf` opens backlog).

### B. Text Encoding & Font Fixes
- **Detector**: Probe `.tjs`/`.ks` for UTF-16LE BOM (`FF FE`), UTF-8 BOM (`EF BB BF`), UTF-8, GBK, and Shift-JIS (`cp932`). Probe NScripter `nscript.dat` (XOR `0x84`) for GBK vs Shift-JIS.
- **KiriKiri Font Fallback**: Bundle a lossless CJK font (e.g. Source Han Sans / Noto Sans CJK) and intercept `Font.face` / `chDefaultFace` in `krkr2_compat.tjs` so Windows/CJK font names (`思源黑体B`, `源ノ角ゴシックB`, `MS Gothic`, `SimHei`) resolve cleanly without missing glyphs.
- **Never Downsample**: Keep all CGs, UI layers, and sprites at 100% original resolution.

### C. Recommended Standardized Error Codes

| Code | Category | Meaning | Suggested Fix Shown to User |
| :--- | :--- | :--- | :--- |
| `E1001` | Detection | Unsupported engine (BGI, Unity, Siglus, YU-RIS, etc.) | Engine is Windows-native; use PC emulator or supported runtime. |
| `E1002` | Detection | Directory contains only unextracted archives (`.rar`/`.7z`/`.zip`) | Extract the game archive first, then re-select the folder. |
| `E2001` | Archive | `Hxv4` KrkrZ encrypted XP3 detected (e.g. `病弱妹`) | Decrypt/unpack XP3 via `GARBro` / `KrkrExtract` before packaging. |
| `E2002` | Archive | Standard encrypted XP3 (`0x80000000`) or custom chunk (`yuz:`/`hnfn`) | Decrypt XP3 archive on PC before repacking for Android. |
| `E2003` | Archive | Oversized backup archive (`.rar`/`.zip`/`.7z`) detected in game dir | Auto-excluded from build to prevent APK/package bloat. |
| `E3001` | Runtime | Closed-source native Win32 plugin required (`emoteplayer.dll`, `psbfile.dll`, `psd.dll`) | Use KRKR Package Export for compatible runtime, or enable fallback warning. |
| `E3002` | Audio | OGG Vorbis (`wuvorbis`) / Opus (`wuopus`) decoder missing in template | Switch to arm64 template with native Vorbis/Opus support. |
| `E3003` | Runtime | Win32/Steam plugin call (`krkrsteam`, `menu`, `win32dialog`) | Handled by `krkr2_compat.tjs` shim; check crash log if custom method missing. |
| `E4001` | Packaging | Game data exceeds APK 2 GB / 4 GB limit (e.g. `病弱妹` 3.5 GB) | Switch to **Standard KRKR Package Export** or external data/OBB mode. |
| `E4002` | Packaging | APK signing or AXML manifest patching failed | Inspect traceback and upload error report to Crash Report Server. |
| `E5001` | Device/ADB | Device ABI mismatch (e.g. 64-bit-only Android 16 vs 32-bit APK) | Select `arm64-v8a` ABI via "检测手机配置 (ADB)". |
| `E5002` | Runtime Crash | Uncaught TJS2 / KAG exception on device | Display on-screen Error Overlay with log path and upload to Crash Server. |
