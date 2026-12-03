# Galaapk Agent 协作与安全规范 (`agent.md`)

本文件定义在本仓库（`g:\Galaapk`）及游戏素材目录（`f:\gal`）上执行任何自动化开发、实机验证、截图排查任务的强制行为规范。所有 Agent（主 Agent、子 Agent、Swarm Worker、Verifier）均须严格遵守。

---

## 一、强制识图门卫机制（Image Gatekeeper）

由于 Galgame / 视觉小说截图、CG、立绘及实机运行画面可能包含 R18 / NSFW / 擦边内容，**严禁任何 Agent 未经门卫检查直接读取、展示或回传游戏相关图片**。

### 1. 统一入口（唯一合规识图通道）
所有需要查看或验证的图片（包括但不限于 `adb screencap` 真机截图、游戏内解包 CG/立绘/BG、打包图标候选图），在调用 `read_file` 或向外输出前，**必须**先通过内置门卫模块检查：

```powershell
python -m galaapk.image_gatekeeper "<图片绝对路径>" [--question "<技术验证问题>"] [--endpoint http://127.0.0.1:1234]
```

- **本地视觉模型服务**：默认连接本地 OpenAI 兼容接口 `http://127.0.0.1:1234`（自动请求 `GET /v1/models` 发现可用视觉模型，过滤 `embed` 模型，通过 `POST /v1/chat/completions` 发送 base64 图片完成本地合规审查与技术问答）。
- **默认技术检查项**（不传 `--question` 时）：检查横竖屏方向、标题/对话框/CJK 字体/按钮是否清晰正常、是否存在报错弹窗、黑屏或排版异常。
- **按需定向提问**：可通过 `--question` 让本地模型直接回答你关心的技术验证问题（例如：“确认是否锁定横屏、底部对话框中文是否清晰、有无 Error 弹窗”），避免自己直接识图。

### 2. SHA-256 持久化缓存策略
- 门卫自动计算目标图片的 **SHA-256** 摘要，结合规范化后的 `question_hash` 作为联合缓存键，持久化写入：
  `g:\Galaapk\.cache\image_gatekeeper_cache.json`
- **同图同问题命中缓存**：若文件内容未变化且问题一致，直接返回缓存结果（`"cached": true`），不重复调用本地 LLM。
- **图片更新自动重查**：只要截图被覆盖或文件字节发生变化，SHA-256 即改变，自动触发本地模型重新审查并原子更新缓存文件。

### 3. 返回 JSON 结构与 Fail-Closed（失败关闭）原则
门卫向 `stdout` 输出标准 JSON：

```json
{
  "safe": true,
  "sha256": "<64位十六进制摘要>",
  "cached": false,
  "technical_summary": "Landscape orientation confirmed. Dialogue box with clear CJK text visible. No error popups.",
  "note": "Image verified SFW; safe for inspection."
}
```

- **严格 Fail-Closed**：当本地 `127.0.0.1:1234` 服务不可达、超时、返回非 JSON 或模型不确定/处于边界状态时，门卫**一律判定 `"safe": false`**，绝不放行。
- **隐私脱敏**：当 `"safe": false` 时，门卫标准输出中**绝不回显图片文件路径**，并在 `note` 中强制提示调用方禁止读取或链接图片。

### 4. 分支处置铁律（必须严格执行）

| 门卫返回结果 | 允许的操作 | 严禁的操作 |
|---|---|---|
| **`"safe": true`** | 可按需调用 `read_file` 人工/多模态复核，或在 Swarm 面板/报告中引用该截图路径与技术结论。 | 仍禁止对 `f:\gal` 原始文件做任何写操作。 |
| **`"safe": false`** | **仅可使用门卫返回的 `technical_summary` 脱敏纯文本技术结论**完成汇报或继续排错；若需更多 UI 细节，继续通过 `--question` 向本地模型发纯文本追问。 | **1. 严禁对该图片调用 `read_file`。<br>2. 严禁在回复、日志、Board 或 Artifact 中回传该图片路径或 `Screenshot:` 链接。<br>3. 严禁描述任何露骨/非技术画面内容。** |

### 5. 标准真机验证链路示例
```powershell
# 1. 抓图到本地临时路径
adb -s <serial> shell screencap -p /sdcard/gal_verify.png
adb -s <serial> pull /sdcard/gal_verify.png "g:\Galaapk\output\gal_verify.png"
adb -s <serial> shell rm -f /sdcard/gal_verify.png

# 2. 先过识图门卫（带 SHA-256 缓存）
python -m galaapk.image_gatekeeper "g:\Galaapk\output\gal_verify.png" `
  --question "Verify technical rendering only: landscape orientation, CJK dialogue clarity, UI buttons, and absence of error popups."

# 3. 根据 JSON 的 safe 字段决定后续动作：
#    - safe == true  -> 可选 read_file 或汇报
#    - safe == false -> 严禁 read_file、严禁输出图片路径，仅汇报 technical_summary
```

---

## 二、项目通用红线
1. **绝不修改原始游戏目录**：`f:\gal\` 下的所有游戏文件夹视为只读资产，任何解密、XP3 补丁注入、字体内嵌、编码转换只能在临时目录或 `g:\Galaapk\output\` 中进行。
2. **绝不将备份压缩包打入产物**：导出 KRKR / ONScripter / 外置数据包时，必须自动排除 `.rar`、`.zip`、`.7z`、`.iso`、`.mds` 等备份压缩包。
3. **无损原画质原则**：图片、CG、音频、XP3 资源一律直通（APK 内以 `ZIP_STORED` + 4B/16KB 对齐封装），禁止有损压缩或降采样。
4. **报错不静默闪退**：PC 打包端与 Android 运行端均须拦截异常、展示结构化错误码与原因，并支持写入/上传报错报告至本地服务端（`galaapk.crash_server`）。
