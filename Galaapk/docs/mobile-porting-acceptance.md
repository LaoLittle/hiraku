# GALArespawn 移植与验收

## 运行入口

Windows 入口为 `dist/GALArespawn.exe`。使用 `build_exe.py --include-templates` 可将 KiriKiri 和 EasyRPG 运行时一起内置到 EXE。可导入游戏目录，也可选择目录里的主程序、归档或脚本。分析后可采用推荐的输出方式，或手动选择包型、ABI、方向、触控预设及 IR 源脚本编码。

```powershell
python build_apk.py "G:\Games\Example" --inspect-only
python build_apk.py "G:\Games\Example" --mode auto --output "G:\GALArespawn\output\Example"
python build_apk.py "G:\Games\Example" --mode apk --deploy --abi arm64-v8a
python build_apk.py "G:\Games\Example" --mode external_apk --deploy --external-data "G:\GALArespawn\output\PreparedXP3"
python build_apk.py "G:\Games\Example\nscript.dat" --mode ir_renpy --script-encoding cp932
```

| 原引擎 | 可生成的产物 |
| --- | --- |
| KiriKiri2/Z | 独立 APK、外置 XP3 引导 APK、KRKR 包、Ren'Py / KAG3 脚本工程 |
| NScripter | ONScripter 包、Ren'Py / KAG3 脚本工程 |
| Artemis | 独立 APK、KRKR XP3、ONScripter 包、Ren'Py / KAG3 / Hiraku 脚本工程 |
| Softpal | 独立 APK、KRKR XP3、Ren'Py / KAG3 / Hiraku 脚本工程（对话与角色名，画面与选项待移植） |
| RPG Maker 2000/2003 | 内嵌 EasyRPG 的独立 APK、可导入 EasyRPG Player 的 `.easyrpg` 包 |
| RPG Maker MV/MZ | 带原始 Web 入口和素材的发布目录，通过 HTTP 在 Android 浏览器打开 |

## 八阶段

| 阶段 | 当前实现和验收依据 |
| --- | --- |
| 识别 | 扫描目录及典型容器头，记录引擎特征、归档错误、关键 DLL 和备份体积。归档不完整时返回原因。 |
| 提取 | 转译时索引散装素材、明文 XP3 和 NSA，按脚本引用定位来源。通用资源研究参考 [GARbro](https://github.com/morkt/GARbro)。 |
| 解码 | 原引擎输出保留素材数据。IR 支持自行指定文本编码，复制兼容媒体，支持将 NSA 的 SPB 无损解码成 BMP。其余格式按引用记录状态。 |
| 脚本 | KAG 和 NScripter 转成 IR，生成 `ir_report.json` 和 `asset_report.json`。未映射指令、缺失素材和多义引用保留为待验收项。 |
| 运行时 | KiriKiri 和 EasyRPG 有独立原生 APK 路径。IR 工程的运行取决于目标引擎、运行组件和剩余脚本语义。 |
| 移动适配 | ADB 获取系统版本、ABI 和内存页大小。KiriKiri 兼容层可捕获 TJS 异常，处理字体、返回键、双指轻点及 RPG 悬停。接触丢失和移动取消依据 [Hiraku 输入处理](https://github.com/LaoLittle/hiraku/tree/master/hiraku_engine/src/input)。 |
| 打包 | APK v2 签名，`.so` 以 APK ZIP 16 KiB 边界对齐。外置引导 APK 让应用创建自己的目录，再经 ADB 逐归档校验 SHA-256。 |
| 实机测试 | 记录启动目标、实际资源读取和异常。每款游戏的全部分支、存读档、动态演出、音视频和后台恢复须按具体游戏验收。 |

## 报错和兼容性

- KiriKiri 的 TJS 脚本错误在 Android 显示错误码和原因。Windows 诊断页可读取目标应用当前进程留下的报告，用户可选择导出 JSON 或上传到配置的服务端。Android 进程被系统终止、原生库崩溃及其他引擎的错误各有独立处理限制。
- 《病弱妹》有六个 Hxv4 归档，另有 E-mote、PSB、PSD 和 KAGParserEx 依赖。已读取 RPG 存档元数据，并验证上游工具可以从本地 EXE 静态恢复前置资源。尚缺可在 Android 使用的完整明文归档、逻辑文件名以及支持相同行为的原生插件。外置 APK 的构建或安装本身只能证明引导器可用。[Hxv4 静态分析](https://github.com/hktkqj/cxdec-hxv4-static-analysis) · [FreeMote](https://github.com/UlyssesWu/FreeMote)
- Artemis、Siglus、BGI 的运行时或源码候选需按目标平台逐个接入和验收。实验性内核的可构建状态和作品可玩状态分开核对。[ShinkiEMU 核心与平台矩阵](https://project-shinkirou.github.io/en/shinkiemu/docs/)
- Ren'Py 原生 SDK 可用于目标工程的 Android 打包。生成的 IR 工程仍需验证脚本、素材和目标引擎行为。[Ren'Py Android 文档](https://www.renpy.org/doc/html/android.html)

## 2026-12-03 验收记录

设备为 Android 16 / API 36，ABI 为 `arm64-v8a`，内存页大小为 4 KiB。桌面独立 EXE 在无同目录模板的目录完成启动自检，53 项自动化测试通过。本轮模板主库的 ELF LOAD 段均为 4 KiB 对齐。16 KiB 页设备仍需更换相应的运行时并单独验收。 [Android 的 ZIP 与 ELF 对齐要求](https://developer.android.com/guide/practices/page-sizes)

| 项目 | 已观察到的结果 |
| --- | --- |
| KiriKiri 独立包 | 本地游戏样本在手机安装并进入标题菜单。引擎记录启动脚本执行结束，门卫放行的画面尺寸为 2712×1220，菜单文字无明显裁切。APK 检查确认含 v2 签名与 arm64 库。 |
| 外置数据 | 自动选为外置 APK，对两个推送归档执行 SHA-256 校验。手机上的大归档为 2,147,484,837 字节，启动脚本读到位于 2 GiB 之后的测试标记。 |
| 独立 RPG APK | EasyRPG 官方测试项目在手机进入游戏 Activity。启动日志确认从 APK 内的 `apk://game.zip` 打开。另测同一项目的资源包能被官方 Player 导入和启动。 |
| Web 导出 | 合成 MV/MZ 结构样例经 Chrome for Android 读取 HTML、脚本和 JSON，脚本发回资源读取成功标记。 |
| 《水仙》IR | 37,034 条 IR 指令，780 条未映射。转译复制或无损解码 2,954 项素材，其中 28 项为 SPB，另有 1 项未解决。Ren'Py 8.6.2 lint 完成，报告两个不可达位置。实际剧情控制仍需验收。 |
| RPG 触控 | 在手机 TJS 虚拟机中注入双接触、移动和失焦序列。有效双指轻点产生一次右键，移动与失焦取消序列没有追加右键。 |
| 报错 | 合成脚本异常在手机保留 `E6000` 弹窗。桌面诊断链路从日志读取原因，上传至隔离本地库，按同一报告 ID 回读。 |
| 《病弱妹》 | 生成外置引导 APK。携带原始六个加密归档进行部署预检返回 `E2001`，预检在安装前终止。游戏运行验收仍待归档和插件处理。 |
| Artemis 转译（《保健室步兵》） | 修复前在 `scenario/001__01_01.ks` 第 26 行以 `E6001` 中止：`Cannot suggest graphics extension for file://./data.xp3>white`。修复后独立 APK 安装并启动，900 余次点按后进程存活、`crash_report.json` 未生成。背景、立绘与中文对话正常渲染，画面尺寸 2712×1220。 |
| Softpal 转译（《ちょっとナマイキなトイレの花子さん》） | 解析 `.pac` 索引、解出 `SCRIPT.SRC`/`TEXT.DAT`，得到 4,114 条带角色名的对话；独立 APK 安装启动，240 次点按后进程存活、无报错报告。 |
| KiriKiri 独立包（回归） | 《の23女324》独立 APK 安装启动进入标题菜单，40 次点按后进程存活、无报错报告。 |

项目中的 `output/acceptance-20261203` 保存测试产物、结构化回执及技术日志。截图遵循本地识图门卫。

## EasyRPG 模板来源

`templates/easyrpg-player.apk` 是官方 EasyRPG Player 0.8.1.1 Android APK。本地 SHA-256 为 `06fae3b0bb39e3efd11c624c16fff343fa192741329444d037a38fbcfa1c2cd6`。独立 APK 使用上游的 `assets/game.zip` 入口，保留其运行时及第三方声明。转发行运行时或 APK 时请一并核对上游许可证和对应源码。 [官方二进制与源码下载](https://easyrpg.org/player/downloads/) · [Player 源码和许可证](https://github.com/EasyRPG/Player)

## NScripter 条件分支与静态立绘复验

Ren'Py 和 KAG3 输出可执行数字变量比较，以及受支持的跳转、子程序调用、返回、数值赋值和静态复制透明立绘操作（`lsp`/`lsph` `:c;`、`vsp`、`csp`）。数字变量按编号寻址，`%01` 与 `%1` 指向同一个槽位；缺失立绘素材的条件分支不会生成损坏的加载指令。未转译的条件保留文件名与行号，记录在 `ir_report.json` 的 `nscripter_conditionals.pending`。复验按 ONScripter 对每项比较应用 `notif` 的语义。 [ONScripter 条件实现](https://github.com/ogapee/onscripter/blob/master/ScriptParser_command.cpp)

接入 `nscripter_sprites.py` 后，《水仙》在两个目标中：
- 可执行条件分支由 99 条提升至 **150 条**，待转译条件由 376 条降至 **325 条**；
- 未映射指令由 780 条降至 **571 条**（新增 125 条 `CHARA` 立绘指令）；
- 自动导出并复制的素材由 2,954 项提升至 **2,985 项**（含 31 项 `chara` 立绘素材），仅 1 项未解决。
- 独立合成样例在 Ren'Py 与 KAG3 两个后端均通过立绘显示/隐藏/清除及缺失素材保护回归测试；同时已落地 `docs/mcp-validation-feedback.txt` 中的 MCP 改进（`adb_logcat` 按包名/PID 与游标过滤、`adb_install_and_launch` 分阶段回执、`adb_app_control`/`adb_transfer_file` 严格返回码映射、`crash_server_control` 独立临时存储目录）。复验后自动化测试为 **57 项全部通过**。整套 KAG3 游戏安装和分支回归仍需按目标游戏验收。
