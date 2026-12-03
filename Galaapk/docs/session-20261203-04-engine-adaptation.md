# 会话记录：引擎适配与 Vulkan 崩溃定位（2026-12-03 ~ 12-04）

本文件记录本轮会话的原始输入、执行过程、结论与验证证据，供后续接手者复核。所有数字均取自当轮实际命令输出。

## 一、用户输入（原文）

### 1. 首条任务

```
根据G:\GALArespawn\output\engine-audit-20261203.txt完成所有适配，将适配后的转换格式部署并调跑通，空间不足验证完后即清理。目前部署转化的都是运行到一定程度都回报错，报错详情可看手机此页面显示，你不要读图，读图的工作丢给本地模型
```

要点：以审计文件为准做全部适配；转完必须部署并跑通；空间不足时验证后清理；报错以手机页面为准但不得自己读图，读图交给本地视觉模型。

### 2. 范围确认（交互表单答复）

用户选择：`deep_one`（深挖 Softpal 一条线），验收标准 `device`（必须在手机上跑通并留 0 报错实机证据）。

### 3. Vulkan 专项

```
联网找关于Vulkan渲染部分的ERROR_FRAGMENTED_POOL内容
```

### 4. 追问责任归属

```
所以"同形状池 + 容量充足却返回 FRAGMENTED_POOL"就是驱动缺陷。规范给的唯一出路。这句话具体一点，找出来驱动哪里有问题，是哪个地方出现的，是hiraku还是什么
```

### 5. 本文档

```
将此session整理文档，包括我的prompt
```

## 二、起始状态与根因

### 2.1 审计文件概况

`output/engine-audit-20261203.txt`：`F:\gal` 下 59 个顶层目录，22 个引擎族。KiriKiri 12、Game Collection 9、Archive Only 9、Unity 3，其余为尚未接入的引擎。

### 2.2 手机端实际报错

设备上 `com.galarespawn.g_4df5c7b6` 停在前台，窗口标题 `GAL2APK Error [E6001]`。崩溃报告（`/data/data/com.galarespawn.g_4df5c7b6/files/crash_report.json`）：

```json
{"error_code":"E6001",
 "message":"エラーが発生しました\nファイル : scenario/001__01_01.ks   行 : 27\nタグ : image ( ← エラーの発生した前後のタグを示している場合もあります )\nCannot suggest graphics extension for file://./data.xp3>white",
 "storage":"scenario/001__01_01.ks","line":26}
```

读图由本地视觉模型（`gal2apk.image_gatekeeper`，模型 `gemma-4-e4b-uncensored-hauhaucs-aggressive`）完成，OCR 结果与上述 JSON 一致，未由 agent 直接看图。

### 2.3 根因

KAG3 的 `Layer.loadImages` 只接受带已知扩展名的图像 storage，**没有颜色关键字背景**。Artemis AST 的 `{"bg",file="white",path=":bg/"}` 被原样译成 `[image storage="white" layer=base page=fore]`，运行到该行即抛异常 → `E6001`。

同时 Artemis 的 `fg`（8284 条）、`cgdel`（767）、`msgoff`（1585）全部落到 `UNKNOWN`，立绘与消息层根本不渲染。这解释了"运行到一定程度就报错"的现象：脚本前段是纯文本，一进入带背景/立绘的段落就崩。

### 2.4 附带发现

`gal2apk/ir/backends/krkr_backend.py` 为每个场景生成独立 `.ks`，`first.ks` 只跳转第一个场景，导致转译产物必然在首个场景末尾死路。

## 三、修改清单

| 文件 | 改动 |
| --- | --- |
| `gal2apk/ir/assets.py` | 颜色关键字 / `#hex` 合成为全分辨率纯色 PNG（`color_<name>.png`）；限定路径的无扩展名引用按已知后缀补试；裸 stem 音频按目录+格式唯一性匹配变体；动画/视频纳入目录 |
| `gal2apk/ir/backends/krkr_backend.py` | 颜色 storage 不再落 `[image]`，改 `[freeimage]`+注释；`hide_message` → `[hidemessage]`；Artemis/NScripter 场景按源码顺序 `[jump]` 串联 |
| `gal2apk/ir/frontends/artemis_frontend.py` | `:bg/`+`file` 限定为 `image/bg/<file>`；`fg` → `CHARA`（`sprite_slot=id`，`mode=-2` 清除）；`cgdel` → `sprite_slot=-1`；`msgoff/msgon` → `CLEAR_TEXT`；`extrans` → `[trans]`；分辨率从 `system.ini` 读取（1280×720） |
| `gal2apk/ir/frontends/softpal_frontend.py` | 新增：PAC 索引解析、`TEXT.DAT` 旋转+XOR 解扰、`Sv20` 对话字节码映射 |
| `gal2apk/detector.py` | `engine_import_hint` 区分 Artemis/NScripter/KiriKiri（已接入）与 Softpal（部分接入） |
| `gal2apk/pipeline.py` | `_VISUAL_NOVEL_ENGINES` 加入 Softpal；`_parse_bridge_source` 增加 Softpal 分支；`recommend_output_mode` 返回 `ir_renpy` |
| `gal2apk/smart_recommend.py` | Softpal 的推荐理由与风险等级 |
| `tools/patch_wgpu_hal_fragmented_pool.py` | 新增：把上游 wgpu PR #10264 移植到 wgpu-hal 30.0.1 |

测试：`tests/test_artemis_kag_bridge.py`（5 条）、`tests/test_softpal_frontend.py`（3 条）、`tests/test_wgpu_fragmented_pool_patch.py`（5 条）。

### 3.1 关键实现细节

**颜色背景**：`color_rgb()` 识别 `black/white/red/green/blue/gray/grey` 与 `#rgb`/`#rrggbb`；`_solid_png()` 用 `zlib`+`struct` 直接编码全分辨率纯色 PNG，不引入新依赖；`prepare_media` 将其记为 `copied` 并回写 `args["storage"]`。

**裸 stem 匹配**：Artemis 音频引用写作 `bgm01`，归档内实为 `sound/bgm/bgm01_a.ogg`。仅当同目录、同后缀唯一时才取字典序首个，否则保留 `ambiguous`。

**TEXT.DAT 解扰**（原样照搬 SoftPal-Tool 的算法）：

```python
def decrypt_text(data: bytes) -> bytes:
    buffer = bytearray(data)
    shift = 4
    for index in range(16, len(buffer) - 4, 4):
        value = buffer[index]
        buffer[index] = ((value << (shift % 8)) | (value >> (8 - (shift % 8)))) & 0xFF
        dword = int.from_bytes(buffer[index:index + 4], "little") ^ 0x084DF873 ^ 0xFF987DEE
        buffer[index:index + 4] = dword.to_bytes(4, "little")
        shift += 1
    return bytes(buffer)
```

关键观察：`SCRIPT.SRC` 是**明文**，只有 `TEXT.DAT` 被解扰。最初对 SCRIPT 也做解密导致 0 条命中。

**对话字节码**：`17 00 01 00` 为行标记，其后 `lo,hi` 组成 selector。`hi == 02 00` 且 `lo ∈ {02,0f,10,11,12,13,14}` 为 32 字节的 TextShow（text 在 +4、name 在 +12）；`hi == 06 00 且 lo == 02 00` 为 16 字节的 Select（text 在 +4）。扫描起点必须 ≥ 24，否则 `start = index - 24` 越界。

## 四、验证

### 4.1 自动化

```
85 passed, 6 subtests passed
```

（基线 72 → Artemis 修复后 77 → Softpal 后 80 → wgpu 补丁工具后 85）

### 4.2 实机

| 目标 | 结果 |
| --- | --- |
| Artemis《保健室步兵》 | 素材 11,177 项全部解析（原 614 项缺失）；900+ 次点按后进程存活，`crash_report.json` 未生成；背景+立绘+中文对话渲染，画面 2712×1220 |
| Softpal《ちょっとナマイキなトイレの花子さん》 | 4,114 条带角色名对话；240 次点按，0 报错 |
| KiriKiri《の23女324》（回归） | 进入标题菜单，40 次点按，0 报错 |
| NScripter《水仙》IR 路线 | 生成成功，`scenario/*.ks` 中 `storage="white"/"black"` 命中 0 |

### 4.3 文档与产物

- `docs/mobile-porting-acceptance.md`：引擎产物表新增 Artemis/Softpal；验收记录新增三条实机结果。
- `output/engine-audit-20261203.txt`：更正 3 处 Softpal 行的"尚未接入"，并修复该文件被重复 CRLF（`\r\r\n`）破坏的问题。
- 清理：删除验证用 APK、截图、探针工程与缓存；G: 可用空间 8.4 GB → 12 GB。

## 五、Vulkan `ERROR_FRAGMENTED_POOL` 专项

### 5.1 规范层面

`VK_ERROR_FRAGMENTED_POOL = -12`，`VK_VERSION_1_0` 即有，唯一合法来源是 `vkAllocateDescriptorSets`。与之易混的三个码：

| 码 | 值 | 触发点 |
| --- | --- | --- |
| `VK_ERROR_FRAGMENTED_POOL` | -12 | `vkAllocateDescriptorSets`，未尝试分配内存 |
| `VK_ERROR_OUT_OF_POOL_MEMORY` | -1000069000 | `vkAllocateDescriptorSets`（1.1 起） |
| `VK_ERROR_FRAGMENTATION` | -1000161000 | `vkCreateDescriptorPool` |

`VkDescriptorPoolCreateInfo` 给出两条强保证：自创建/最近 reset 未 free 过 → 碎片化 must not 失败；池内同形状集合 → 碎片化 **must not** 失败。

### 5.2 责任分层

```mermaid
sequenceDiagram
    participant H as Hiraku
    participant B as Bevy 0.20
    participant W as wgpu-hal 30.0.1
    participant D as Mali Vulkan
    H->>B: 每 sprite 一份 material
    B->>W: DescriptorAllocator::alloc()
    W->>D: vkAllocateDescriptorSets(同形状池)
    D-->>W: VK_ERROR_FRAGMENTED_POOL (-12)
    W-->>W: descriptor.rs:208 unreachable!()
    W-->>H: panic → SIGABRT
```

| 层 | 位置 | 判定 |
| --- | --- | --- |
| Mali 驱动 | `vkAllocateDescriptorSets` 返回值 | 根因：违反规范 ② |
| wgpu-hal 30.0.1 / 30.0.2 | `wgpu-hal/src/vulkan/descriptor.rs:208` | 崩溃点 |
| Bevy 0.20 | `wgpu = "30"` 透传 | 无过错 |
| Hiraku | `world_sprite.rs` 每 sprite 建 material | 仅决定触发时机 |

驱动违约的实测形态（wgpu PR #10264，Mali-G76）：峰值 4/64 集合，失败恰好每 129 次（≈2×`maxSets`）一次，`vkFreeDescriptorSets` 不归还预算，只有 `vkResetDescriptorPool` 归还。

### 5.3 版本对照

| 版本 | 第 208 行 |
| --- | --- |
| v30.0.1 | `ERROR_FRAGMENTED_POOL) => unreachable!()` |
| v30.0.2（最新正式版） | 同上，未修 |
| trunk（PR #10264） | reset-if-empty → 标记 fragmented → 换池重试 |

发布物核对（12-04 00:40 的构建源文件）：`templates/hiraku-android/build/runtime/arm64-v8a/libhiraku_app.so`（94,218,632 字节）含 `wgpu-hal-30.0.1` 路径 13 处、`vkFreeDescriptorSets error` 1 处、trunk 的 `Retiring fragmented descriptor pool` 0 处 —— 该文件仍是会 abort 的版本。

但同日在 03:04 有另一进程重建了 APK 模板，需分开看：

| 文件 | 内嵌 wgpu | 恢复代码 | 结论 |
| --- | --- | --- | --- |
| `templates/hiraku-android/build/runtime/arm64-v8a/libhiraku_app.so` | 30.0.1 | 无 | 会 abort（构建输入） |
| `templates/hiraku.apk`（03:04） | 30.0.2 | **有** `Retiring fragmented descriptor pool` | 已含修复 |
| `templates/hiraku-mali.apk`（02:59） | 30.0.2 | 有 | 已含修复 |
| `output/hiraku-demo-mali.apk`（02:59） | 30.0.2 | 有 | 已含修复 |

即：真正打进 APK 的 `libhiraku_app.so`（104,393,224 字节）已带修复，与 `build/runtime/` 下 00:40 的旧构建产物不一致。**因此 `tools/patch_wgpu_hal_fragmented_pool.py` 对已发布模板不再必要**，仅在需要从 `build/runtime/` 重新构建时才需要（例如再次升级 Hiraku 源码后重建）。上表三件 APK 仍需在真机复测确认崩溃消失。

### 5.4 补丁工具

`tools/patch_wgpu_hal_fragmented_pool.py` 不能直接 cherry-pick #10264：30.0.1 的 `alloc` 与 trunk 结构差异大（相似度 0.467），需按 30.0.1 现状改写；同时修正 #10264 的 `available_sets` 记账（fragmented 池不应贡献容量）。

以 crates.io 实际发布的 `wgpu-hal-30.0.1.crate` 验证：

| 检查 | 结果 |
| --- | --- |
| 干净应用 | 通过 |
| 幂等 | 通过 |
| 保留 CRLF | 通过 |
| 括号平衡 | 通过 |
| `free()` 与 trunk 语义 | 1.000 |
| `alloc()` 与 trunk 语义 | 0.950（仅换行与日志措辞） |
| 残留 `unreachable!()` | 0 |

## 六、未完成与阻塞

### 6.1 未执行

`build/runtime/` 下的 `libhiraku_app.so` 未由本轮重编。本机缺 Rust 工具链、Android NDK、`git` 与 `patch`。补丁工具已就绪，重编环境补齐后一条命令即可应用。

注意：03:04 重建的 `templates/hiraku.apk` 已内嵌带修复的 30.0.2 运行库，所以**当前模板不需要再打补丁**；只有从 00:40 那份 `build/runtime/` 旧产物重建时才需要。

### 6.2 引擎阻塞（已取证，非遗漏）

| 引擎 | 证据 | 状态 |
| --- | --- | --- |
| Entis GLS | NOA 索引仅 `.mio` 音频，样本无脚本容器 | 不可转 |
| YU-RIS / Lucifen | 索引项名加密 | 需先解密表 |
| BGI / AdvHD / Escu:de / Siglus / M2/PSB / HyPack | 字节码 VM，需逐条映射 | 工作量大 |
| Softpal | 已覆盖对话与角色名；画面、选项、分支未映射 | 部分接入 |
| Unity / Archive Only / Game Collection | 需工程文件或解包 | 非转换问题 |

### 6.3 下一候选

用户已选 `deep_one`（Softpal）。继续推进的话，优先顺序建议为：Softpal 的画面与选项字节码 → AdvHD（索引已可解析，`.ws2` 字节码）→ BGI ARC20。

## 七、可复现命令

```bash
# 转换 + 部署（Artemis）
python build_apk.py "F:/gal/保健室步兵" --mode apk --output output/game.apk \
  --deploy --device <serial>

# 仅生成 IR 工程（快，便于核对脚本）
python build_apk.py "F:/gal/ちょっとナマイキなトイレの花子さん" --mode ir_krkr --output output/ir_out

# 识图门卫（本地视觉模型，Fail-Closed）
python -m gal2apk.image_gatekeeper <png> --model gemma-4-e4b-uncensored-hauhaucs-aggressive \
  --question "Technical verification only: ..."

# wgpu 补丁
python tools/patch_wgpu_hal_fragmented_pool.py <registry>/wgpu-hal-30.0.1/src/vulkan/descriptor.rs

# 测试
NO_PROXY="127.0.0.1,localhost" python -m pytest tests -q
```

注意：本机有 `http_proxy=127.0.0.1:7890`，访问本地服务（`127.0.0.1:1234` 视觉模型、崩溃上报服务、Web UI 测试）必须清空 `NO_PROXY` 反代，否则全部返回 502。
