"""Game directory analyzer and engine detector."""
from __future__ import annotations

import os
import re
import struct
import zlib
from dataclasses import dataclass, field
from pathlib import Path
from typing import List, Optional


XP3_MAGIC = b"XP3\r\n \n\x1a\x8b\x67\x01"

BACKUP_ARCHIVE_EXTS = frozenset({".rar", ".zip", ".7z", ".iso", ".mds"})
APK_SIZE_WARNING_BYTES = 2 * 1024 * 1024 * 1024  # 2 GiB

# Critical Win32 DLL plugins -> (error_code, severity, summary)
CRITICAL_PLUGINS: dict[str, tuple[str, str, str]] = {
    "emoteplayer.dll": (
        "E3001",
        "blocker",
        "E-mote Live2D animation plugin (closed-source Win32 x86; no arm64 krkrsdl2 equivalent)",
    ),
    "psbfile.dll": (
        "E3001",
        "blocker",
        "M2 PSB binary motion/resource plugin (closed-source Win32 x86)",
    ),
    "psd.dll": (
        "E3001",
        "blocker",
        "PSD layered sprite rendering plugin (Win32 native)",
    ),
    "wuopus.dll": (
        "E3002",
        "warning",
        "Opus audio decoder (requires arm64 runtime with Opus support)",
    ),
    "wuvorbis.dll": (
        "E3002",
        "warning",
        "OGG Vorbis audio decoder (requires arm64 template with libwuvorbis.so)",
    ),
    "extrans.dll": (
        "E3003",
        "info",
        "Extended transitions (auto-fallback to crossfade via krkr2_compat.tjs)",
    ),
    "kagparserex.dll": (
        "E3003",
        "warning",
        "KAGParserEx extended KAGEX parser (requires KAGEX compatibility shim)",
    ),
    "alphamovie.dll": (
        "E3003",
        "warning",
        "Alpha-channel movie playback plugin (Win32 native)",
    ),
}


@dataclass
class Xp3Info:
    path: str
    filename: str
    size: int
    total_files: int = 0
    encrypted_files: int = 0
    error: Optional[str] = None
    protection: str = "plain"
    custom_chunk: Optional[str] = None
    entries: List[str] = field(default_factory=list)

    @property
    def is_encrypted(self) -> bool:
        return (
            self.encrypted_files > 0
            or self.protection in ("encrypted", "hxv4", "custom-magic")
            or self.protection.startswith("custom:")
        )


@dataclass
class GameInfo:
    root_dir: str
    name: str
    engine: str
    total_size: int
    xp3_files: List[Xp3Info] = field(default_factory=list)
    extra_files: List[str] = field(default_factory=list)
    fonts: List[str] = field(default_factory=list)
    icon_candidates: List[str] = field(default_factory=list)
    warnings: List[str] = field(default_factory=list)
    backup_archives: List[str] = field(default_factory=list)
    backup_archives_size: int = 0
    detected_plugins: List[str] = field(default_factory=list)
    critical_plugins: List[str] = field(default_factory=list)
    recommended_mode: str = "apk"
    engine_evidence: List[str] = field(default_factory=list)


def inspect_xp3(path: str, *, collect_entries: bool = False) -> Xp3Info:
    info = Xp3Info(
        path=path,
        filename=os.path.basename(path),
        size=os.path.getsize(path),
    )
    try:
        with open(path, "rb") as f:
            magic = f.read(11)
            if magic != XP3_MAGIC:
                info.protection = "custom-magic"
                info.error = f"Non-standard XP3 magic: {magic!r}"
                return info
            idx_off = struct.unpack("<Q", f.read(8))[0]
            f.seek(idx_off)
            flags = struct.unpack("<B", f.read(1))[0]
            if flags == 0x80:
                _sz = struct.unpack("<Q", f.read(8))[0]
                real_off = struct.unpack("<Q", f.read(8))[0]
                f.seek(real_off)
                flags = struct.unpack("<B", f.read(1))[0]
            if flags & 1:
                csz, _usz = struct.unpack("<QQ", f.read(16))
                raw = zlib.decompress(f.read(csz))
            else:
                usz = struct.unpack("<Q", f.read(8))[0]
                raw = f.read(usz)

            pos = 0
            total = 0
            encrypted = 0
            while pos + 12 <= len(raw):
                tag = raw[pos : pos + 4]
                clen = struct.unpack("<Q", raw[pos + 4 : pos + 12])[0]
                chunk = raw[pos + 12 : pos + 12 + clen]
                pos += 12 + clen
                if tag == b"Hxv4":
                    info.protection = "hxv4"
                    info.custom_chunk = "Hxv4"
                elif tag == b"File":
                    total += 1
                    p2 = 0
                    while p2 + 12 <= len(chunk):
                        t2 = chunk[p2 : p2 + 4]
                        l2 = struct.unpack("<Q", chunk[p2 + 4 : p2 + 12])[0]
                        c2 = chunk[p2 + 12 : p2 + 12 + l2]
                        p2 += 12 + l2
                        if t2 == b"info" and len(c2) >= 4:
                            eflag = struct.unpack("<I", c2[0:4])[0]
                            if eflag & 0x80000000:
                                encrypted += 1
                            if collect_entries and len(c2) >= 22:
                                nlen = struct.unpack("<H", c2[20:22])[0]
                                end_n = 22 + nlen * 2
                                if end_n <= len(c2):
                                    entry_name = c2[22:end_n].decode(
                                        "utf-16-le", errors="replace"
                                    )
                                    info.entries.append(entry_name)
                            break
                elif tag in (b"yuz:", b"hnfn") or (
                    info.protection == "plain" and tag not in (b"time", b"adlr", b"segm", b"info")
                ):
                    tag_str = tag.decode("ascii", errors="replace")
                    if info.protection == "plain":
                        info.protection = f"custom:{tag_str}"
                        info.custom_chunk = tag_str
            info.total_files = total
            info.encrypted_files = encrypted
            if info.protection == "plain" and encrypted > 0:
                info.protection = "encrypted"
    except Exception as exc:
        info.protection = "error"
        info.error = str(exc)
    return info


_ARCHIVE_SIGNATURES = {
    ".xp3": ((XP3_MAGIC, "KiriKiri", "XP3"),),
    ".pfs": ((b"pf6", "Artemis", "PF6"), (b"pf8", "Artemis", "PF8")),
    ".rpa": ((b"RPA-", "RenPy", "RPA"),),
    ".rpyc": ((b"RENPY RPC2", "RenPy", "RENPY RPC2"),),
    ".arc": ((b"BURIKO ARC20", "BGI/Ethornell", "BURIKO ARC20"),),
    ".noa": ((b"Entis\x1a", "Entis GLS", "Entis"),),
    ".lpk": ((b"LPK1", "Lucifen", "LPK1"),),
    ".pak": ((b"HyPack", "Kogado / HyPack", "HyPack"),),
    ".dat": ((b"GAMEDAT PAC2", "GameData PAC2", "GAMEDAT PAC2"),
             (b"GAMEDAT PACK", "GameData PAC2", "GAMEDAT PACK")),
    ".bin": ((b"ESC-ARC2", "Escu:de", "ESC-ARC2"),),
    ".xfl": ((b"LB\x01", "Liar-soft / XFL", "LB"),),
    ".ypf": ((b"YPF\0", "YU-RIS", "YPF"),),
    ".pck": ((b"GDPC", "Godot", "GDPC"),),
    ".pac": ((b"PAC ", "Softpal", "PAC 20"), (b"PAC\0", "NeXAS", "PAC 00")),
}

_NON_GAME_DIRS = {
    "backup", "backups", "savedata", "save", "saves", "userdata", "plugins", "plugin",
    "directx", "runtime", "fonts", "font", "dmmgameplayer", "patch", "patches",
    "补丁", "备份", "原版备份", "全cg存档", "汉化补丁",
}


def _read_marker(path: Path, tail: int = 0) -> bytes:
    try:
        with path.open("rb") as stream:
            if tail:
                stream.seek(-tail, os.SEEK_END)
            return stream.read(16)
    except OSError:
        return b""


def _directory_entries(root: Path) -> dict[str, Path]:
    try:
        return {item.name.casefold(): item for item in root.iterdir()}
    except OSError:
        return {}


def _probe_engine(root: Path, entries: dict[str, Path]) -> tuple[str, list[str]]:
    files = {name: item for name, item in entries.items() if item.is_file()}
    names = set(files)
    if {"rpg_rt.ldb", "rpg_rt.lmt"} <= names:
        return "RPG Maker 2000/2003", ["RPG_RT.ldb", "RPG_RT.lmt"]
    for folder in (root, entries.get("www", root / "www")):
        if not (folder / "index.html").is_file():
            continue
        for core, engine in (("rmmz_core.js", "RPG Maker MZ"), ("rpg_core.js", "RPG Maker MV")):
            if (folder / "js" / core).is_file():
                return engine, [str((folder / "js" / core).relative_to(root))]

    # A matched Windows player and its companion data folder distinguish Unity
    # builds from a folder with a stray Unity resource or patch.
    for name, folder in entries.items():
        if not name.endswith("_data") or name[:-5] + ".exe" not in names or not folder.is_dir():
            continue
        markers = [marker for marker in ("globalgamemanagers", "data.unity3d", "mainData", "resources.assets")
                   if (folder / marker).is_file()]
        if markers or "unityplayer.dll" in names:
            if "gameassembly.dll" in names or (folder / "il2cpp_data").is_dir():
                backend = "IL2CPP"
            elif (folder / "Managed" / "Assembly-CSharp.dll").is_file() or "monobleedingedge" in entries:
                backend = "Mono"
            else:
                backend = "未判定"
            return "Unity", [f"{folder.name}/（Windows 玩家，{backend}）", *markers]

    if "siglusengine.exe" in names or {"scene.pck", "gameexe.dat"} <= names:
        return "Siglus", sorted(names & {"siglusengine.exe", "scene.pck", "gameexe.dat"})
    if "advhd.exe" in names and "advhd.cpk" in names:
        return "AdvHD", ["AdvHD.exe", "AdvHD.cpk"]
    if "bgi.gdb" in names or ("bgi.hvl" in names and any(name.endswith(".arc") for name in names)):
        return "BGI/Ethornell", sorted(names & {"bgi.exe", "bgi.gdb", "bgi.hvl"})
    hcb = next((file.name for name, file in files.items() if name.endswith(".hcb")), "")
    if hcb and (any(name.startswith("fvp") and name.endswith(".dll") for name in names) or
                {"graph.bin", "bgm.bin", "voice.bin"} <= names):
        return "FVP", [hcb, *sorted(name for name in names if name.startswith("fvp") and name.endswith(".dll"))]

    data = _directory_entries(entries.get("data", root / "data"))
    if {"basicdata.wolf", "mapdata.wolf"} <= data.keys():
        return "WOLF RPG Editor", ["Data/BasicData.wolf", "Data/MapData.wolf"]
    game_data = _directory_entries(entries.get("gamedata", root / "gamedata"))
    for name, file in game_data.items():
        if name.endswith(".pack") and _read_marker(file, tail=28).startswith(b"FilePackVer"):
            return "QLIE", [f"{file.relative_to(root)}（FilePackVer）"]

    if {"script_body.bin", "scenario_info.psb.m"} <= names:
        if _read_marker(files["scenario_info.psb.m"]).startswith((b"mdf\0", b"PSB\0")):
            return "M2 / PSB", ["scenario_info.psb.m", "script_body.bin"]

    if "data.dat" in files and any(name.endswith(".exe") for name in names):
        arc = _directory_entries(entries.get("arc", root / "arc"))
        if {"bgimage.dat", "bgm.dat", "voice.dat"} <= arc.keys():
            header = _read_marker(files["data.dat"])
            name_bytes = bytes(value ^ 0x80 for value in header[2:]).split(b"\0", 1)[0]
            if re.fullmatch(rb"[A-Za-z0-9_]+\.ks", name_bytes, flags=re.IGNORECASE):
                evidence = ["data.dat（DAT 索引内有 .ks 条目）", "arc/bgimage.dat"]
                for path in files.values():
                    if path.suffix.casefold() != ".exe":
                        continue
                    try:
                        with path.open("rb") as stream:
                            executable = stream.read(32 * 1024**2)
                    except OSError:
                        continue
                    if "CucumberEngine".encode("utf-16le") in executable:
                        return "CucumberEngine", [f"{path.name}（CucumberEngine）", *evidence]
                return "Custom DAT / runtime unverified", evidence

    archives = [(file, file.suffix.casefold()) for file in files.values()]
    for sub in ("pac", "game"):
        archives.extend(
            (file, file.suffix.casefold()) for file in
            _directory_entries(entries.get(sub, root / sub)).values() if file.is_file()
        )
    matches = {}
    for file, extension in archives:
        if re.fullmatch(r".+\.pfs\.\d{3}", file.name.casefold()):
            extension = ".pfs"
        if extension in _ARCHIVE_SIGNATURES:
            header = _read_marker(file)
            for signature, engine, label in _ARCHIVE_SIGNATURES[extension]:
                if header.startswith(signature) and engine not in matches:
                    matches[engine] = f"{file.relative_to(root)}（{label}）"
                    break
    # A distinct engine archive beats generic auxiliary formats that may ship with it.
    for engine in ("KiriKiri", "RenPy", "Artemis", "BGI/Ethornell", "Entis GLS", "Lucifen",
                   "Kogado / HyPack", "GameData PAC2", "Escu:de", "Liar-soft / XFL",
                   "YU-RIS", "Godot", "Softpal", "NeXAS"):
        if engine in matches:
            return engine, [matches[engine]]

    suffixes = {file.suffix.casefold() for file in files.values()}
    data_suffixes = {file.suffix.casefold() for file in data.values() if file.is_file()}
    for extension, asset, engine in (
        (".rgss3a", ".rvdata2", "RPG Maker VX Ace"),
        (".rgss2a", ".rvdata", "RPG Maker VX"),
        (".rgssad", ".rxdata", "RPG Maker XP"),
    ):
        if extension in suffixes or asset in (suffixes | data_suffixes):
            return engine, [extension if extension in suffixes else asset]
    for extensions, engine in (
        ({".nsa"}, "NScripter"), ({".ks", ".tjs"}, "KiriKiri"), ({".rpy"}, "RenPy"),
        ({".ast"}, "Artemis"), ({".int", ".cst"}, "CatSystem2"),
    ):
        marker = next((file.name for name, file in files.items()
                       if file.suffix.casefold() in extensions), None)
        if marker:
            return engine, [marker]
    if names & {"nscript.dat", "0.txt", "00.txt"}:
        return "NScripter", sorted(names & {"nscript.dat", "0.txt", "00.txt"})
    if "data.xp3" in names and not _read_marker(files["data.xp3"]).startswith(b"EVB\0"):
        return "KiriKiri", ["data.xp3（归档头未通过验证）"]
    game = _directory_entries(entries.get("game", root / "game"))
    if any(file.suffix.casefold() in {".rpy", ".rpyc"} for file in game.values() if file.is_file()):
        return "RenPy", ["game/（Ren’Py 脚本）"]
    return "unknown", []


def _find_game_root(root: Path) -> tuple[Path, str, list[str]]:
    entries = _directory_entries(root)
    engine, evidence = _probe_engine(root, entries)
    if engine != "unknown":
        return root, engine, evidence

    candidates = []
    pending = [(item, 1) for name, item in sorted(entries.items()) if not name.startswith(".")]
    for folder, depth in pending:
        if len(candidates) >= 16:
            break
        name = folder.name.casefold()
        if (name in _NON_GAME_DIRS or "补丁" in name or not folder.is_dir()
                or folder.is_symlink() or getattr(folder, "is_junction", lambda: False)()):
            continue
        children = _directory_entries(folder)
        engine, evidence = _probe_engine(folder, children)
        if engine != "unknown":
            candidates.append((folder, engine, evidence))
        elif depth < 3:
            pending.extend((item, depth + 1) for name, item in sorted(children.items()) if not name.startswith("."))
    if len(candidates) == 1:
        path, engine, evidence = candidates[0]
        return path, engine, [f"游戏子目录：{path.relative_to(root)}", *evidence]
    if candidates:
        return root, "Game Collection", [f"{path.relative_to(root)} → {engine}" for path, engine, _ in candidates]
    return root, "unknown", []


def is_backup_archive(filename: str) -> bool:
    return (Path(filename).suffix.casefold() in BACKUP_ARCHIVE_EXTS or
            bool(re.search(r"\.(?:7z|zip|rar)\.\d{3}$", filename, flags=re.IGNORECASE)))


def engine_import_hint(info: GameInfo) -> str:
    if info.engine == "Game Collection":
        return "检测到多个游戏根目录，请选中其中一个游戏子目录。"
    if info.engine == "Archive Only":
        return "检测到游戏压缩包或光盘镜像。请解压或挂载后选择实际游戏目录。"
    if info.engine == "Unity":
        return "已识别 Unity Windows 成品。原生 Android 导出需要 Unity 工程和 Android 模块。"
    if info.engine == "unknown":
        return "尚未找到可确认的引擎标记。可从实际游戏目录选主程序再次识别。"
    if info.engine == "Custom DAT / runtime unverified":
        return "识别到专用 DAT 归档和 Windows 主程序。实际引擎仍待核实，尚无可用 Android 运行时。"
    if info.engine == "CucumberEngine":
        return "已识别 CucumberEngine 的 Windows 主程序和专用 DAT。转换需要独立的脚本及资源前端。"
    if info.engine == "Softpal":
        return "已接入 Softpal：可解析 .pac 归档并解码 SCRIPT.SRC / TEXT.DAT 对话。画面与选项仍在移植中。"
    if info.engine in ("Artemis", "NScripter", "KiriKiri"):
        return "已接入统一 IR 转译，可选独立 APK、KRKR、ONS、Ren'Py 或 Hiraku 输出。"
    return f"已识别 {info.engine}，该引擎的 Android 或跨格式转换链路尚未接入。"


def detect_game(game_dir: str) -> GameInfo:
    root_dir = os.path.abspath(game_dir)
    if not os.path.isdir(root_dir):
        raise FileNotFoundError(f"Game directory not found: {root_dir}")

    selected_root, engine, evidence = _find_game_root(Path(root_dir))
    root_dir = str(selected_root)
    name = selected_root.name
    has_game_program = False
    xp3_paths: List[str] = []
    fonts: List[str] = []
    icon_candidates: List[str] = []
    backup_archives: List[str] = []
    backup_archives_size = 0
    plugins_map: dict[str, str] = {}
    total_size = 0

    for dp, dirs, fns in os.walk(root_dir):
        dirs[:] = [directory for directory in dirs
                   if not getattr(Path(dp) / directory, "is_junction", lambda: False)()]
        rel = os.path.relpath(dp, root_dir)
        rel_parts = [] if rel == "." else rel.replace("\\", "/").split("/")
        in_plugin_dir = bool(rel_parts) and rel_parts[0].lower() in ("plugin", "plugins")
        for fn in fns:
            fp = os.path.join(dp, fn)
            try:
                sz = os.path.getsize(fp)
            except OSError:
                sz = 0
            ext = os.path.splitext(fn)[1].lower()
            rel_file = fn if rel == "." else os.path.join(rel, fn)

            if is_backup_archive(fn):
                backup_archives.append(rel_file)
                backup_archives_size += sz
                continue

            total_size += sz
            if ext == ".exe" and not (rel_parts and rel_parts[0].casefold() in _NON_GAME_DIRS):
                if not re.match(r"(?i)(setup|unins|config|filecheck|vcredist|dxsetup)", fn):
                    has_game_program = True
            if rel == "." and ext == ".xp3":
                xp3_paths.append(fp)
            if in_plugin_dir and ext == ".dll":
                plugins_map.setdefault(fn.lower(), fn)
            if ext in (".ttf", ".ttc", ".otf"):
                fonts.append(fp)
            if ext in (".ico", ".png", ".jpg", ".bmp") and rel == ".":
                icon_candidates.append(fp)

    if engine == "unknown" and backup_archives and not has_game_program:
        engine = "Archive Only"
        evidence = backup_archives[:8]

    info = GameInfo(
        root_dir=root_dir,
        name=name,
        engine=engine,
        total_size=total_size,
        fonts=fonts,
        icon_candidates=icon_candidates,
        backup_archives=sorted(backup_archives),
        backup_archives_size=backup_archives_size,
        engine_evidence=evidence,
    )

    if backup_archives:
        b_mb = backup_archives_size / (1024 * 1024)
        sample = ", ".join(info.backup_archives[:3])
        if len(info.backup_archives) > 3:
            sample += f" (+{len(info.backup_archives) - 3} more)"
        info.warnings.append(
            f"[E2003] Excluded {len(info.backup_archives)} backup archive(s) ({b_mb:.1f} MB) from game size: {sample}"
        )

    if engine == "KiriKiri":
        has_blocker = False
        has_encrypted = False
        for xp in sorted(xp3_paths):
            is_plugin_xp3 = os.path.basename(xp).lower() == "plugin.xp3"
            xinfo = inspect_xp3(xp, collect_entries=is_plugin_xp3)
            info.xp3_files.append(xinfo)
            if is_plugin_xp3 and xinfo.entries:
                for entry in xinfo.entries:
                    bn = os.path.basename(entry.replace("\\", "/"))
                    if bn.lower().endswith(".dll"):
                        plugins_map.setdefault(bn.lower(), bn)
            if xinfo.error:
                info.warnings.append(f"[E2002] {xinfo.filename}: {xinfo.error}")
                has_encrypted = True
            elif xinfo.protection == "hxv4":
                has_encrypted = True
                has_blocker = True
                info.warnings.append(
                    f"[E2001] {xinfo.filename}: KrkrZ Hxv4 encrypted index & obfuscated filenames "
                    f"({xinfo.encrypted_files}/{xinfo.total_files}) — decrypt on PC before Android packaging"
                )
            elif xinfo.protection.startswith("custom:"):
                has_encrypted = True
                has_blocker = True
                info.warnings.append(
                    f"[E2002] {xinfo.filename}: custom KrkrZ chunk '{xinfo.custom_chunk}' "
                    f"({xinfo.encrypted_files}/{xinfo.total_files} encrypted) — decrypt before packaging"
                )
            elif xinfo.is_encrypted:
                has_encrypted = True
                info.warnings.append(
                    f"[E2002] {xinfo.filename}: {xinfo.encrypted_files}/{xinfo.total_files} entries marked encrypted"
                )

        if not any(x.filename.lower() == "data.xp3" for x in info.xp3_files):
            info.warnings.append("No top-level data.xp3 found")

        info.detected_plugins = sorted(plugins_map.values(), key=str.lower)
        for key in sorted(plugins_map):
            if key in CRITICAL_PLUGINS:
                orig_name = plugins_map[key]
                code, severity, desc = CRITICAL_PLUGINS[key]
                info.critical_plugins.append(orig_name)
                if severity == "blocker":
                    has_blocker = True
                info.warnings.append(f"[{code}] Plugin {orig_name}: {desc}")

        if total_size > APK_SIZE_WARNING_BYTES:
            gb = total_size / (1024 * 1024 * 1024)
            info.warnings.append(
                f"[E4001] True game size is {gb:.2f} GiB (>2 GiB single-APK limit) — recommend Standard KRKR Package Export"
            )
            info.recommended_mode = "krkr"
        elif has_blocker or has_encrypted:
            info.recommended_mode = "krkr"
        else:
            info.recommended_mode = "apk"
    else:
        info.recommended_mode = "unsupported"
        if engine == "unknown" and backup_archives and total_size == 0:
            info.warnings.append(
                "[E1002] Directory contains only unextracted archives — extract the game first"
            )

    return info
