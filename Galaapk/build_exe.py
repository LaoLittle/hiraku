"""PyInstaller packaging script to build standalone Galaapk.exe.

Usage:
    python build_exe.py                  # Build standalone onefile Galaapk.exe
    python build_exe.py --onedir         # Build folder-based distribution
    python build_exe.py --include-templates  # Also embed templates/ inside exe
    python build_exe.py --check          # Verify entry point, assets, and imports only
"""
from __future__ import annotations

import argparse
import importlib.util
import os
import shutil
import subprocess
import sys
from pathlib import Path

BASE_DIR = Path(__file__).resolve().parent
ENTRY_SCRIPT = BASE_DIR / "gui_app.py"
APP_NAME = "Galaapk"
DIST_DIR = BASE_DIR / "dist"
BUILD_DIR = BASE_DIR / "build"

# Data files always bundled into the executable (src relative to BASE_DIR, dest inside bundle)
REQUIRED_DATA_FILES = [
    ("keystore", "keystore"),
    ("assets", "assets"),
]

TEMPLATE_DATA_FILES = [("templates/hiraku.apk", "templates")]

HIDDEN_IMPORTS = [
    "galaapk",
    "galaapk.detector",
    "galaapk.builder",
    "galaapk.apk_signer",
    "galaapk.axml_patcher",
    "galaapk.dex_patcher",
    "galaapk.xp3_patcher",
    "galaapk.xp3_decrypt",
    "galaapk.nscripter_packer",
    "galaapk.hxv4_analyzer",
    "galaapk.external_data_builder",
    "galaapk.image_gatekeeper",
    "galaapk.pipeline",
    "galaapk.errors",
    "galaapk.device_probe",
    "galaapk.crash_server",
    "galaapk.krkr_exporter",
    "galaapk.encoding_tools",
    "galaapk.anime_ui",
    "galaapk.smart_recommend",
    "galaapk.ir",
    "galaapk.ir.schema",
    "galaapk.ir.ai_rule_engine",
    "galaapk.ir.frontends",
    "galaapk.ir.frontends.kag_frontend",
    "galaapk.ir.frontends.nscripter_frontend",
    "galaapk.ir.backends",
    "galaapk.ir.backends.hiraku_backend",
    "PIL._tkinter_finder",
]


def check_environment() -> tuple[bool, list[str]]:
    """Validate that required source files, assets, and modules exist."""
    issues: list[str] = []

    if not ENTRY_SCRIPT.is_file():
        issues.append(f"Missing entry script: {ENTRY_SCRIPT}")

    for rel_src, _dst in REQUIRED_DATA_FILES:
        src_path = BASE_DIR / rel_src
        if not src_path.exists():
            issues.append(f"Missing required asset: {src_path}")

    for rel_src, _dst in TEMPLATE_DATA_FILES:
        src_path = BASE_DIR / rel_src
        if not src_path.is_file():
            issues.append(f"Missing Hiraku runtime template: {src_path}")

    for mod_name in ("tkinter", "PIL", "cryptography"):
        if importlib.util.find_spec(mod_name) is None:
            issues.append(f"Python package not installed: {mod_name}")

    return (len(issues) == 0), issues


def build_pyinstaller_command(
    onefile: bool = True,
    console: bool = False,
    include_templates: bool = False,
    icon_path: str | None = None,
    clean: bool = False,
) -> list[str]:
    """Construct the PyInstaller CLI invocation."""
    sep = ";" if os.name == "nt" else ":"
    cmd = [
        sys.executable,
        "-m",
        "PyInstaller",
        "--noconfirm",
        "--name",
        APP_NAME,
        "--distpath",
        str(DIST_DIR),
        "--workpath",
        str(BUILD_DIR),
        "--specpath",
        str(BUILD_DIR),
    ]

    if clean:
        cmd.append("--clean")
    cmd.append("--onefile" if onefile else "--onedir")
    cmd.append("--console" if console else "--windowed")

    default_icon = BASE_DIR / "assets" / "app_icon.ico"
    resolved_icon = Path(icon_path).resolve() if icon_path else (default_icon if default_icon.is_file() else None)
    if resolved_icon is not None:
        cmd.extend(["--icon", str(resolved_icon)])

    for rel_src, dst in REQUIRED_DATA_FILES:
        src_path = BASE_DIR / rel_src
        if src_path.exists():
            cmd.extend(["--add-data", f"{src_path}{sep}{dst}"])

    if include_templates:
        for rel_src, dst in TEMPLATE_DATA_FILES:
            src_path = BASE_DIR / rel_src
            if src_path.exists():
                cmd.extend(["--add-data", f"{src_path}{sep}{dst}"])

    for mod in HIDDEN_IMPORTS:
        if importlib.util.find_spec(mod) is not None or mod.startswith("galaapk."):
            cmd.extend(["--hidden-import", mod])

    cmd.append(str(ENTRY_SCRIPT))
    return cmd


def copy_external_runtime_assets(target_dir: Path, include_templates: bool) -> None:
    """Refresh the sibling Hiraku template for builds that use external data."""
    if not include_templates:
        for rel_src, destination in TEMPLATE_DATA_FILES:
            tpl_src = BASE_DIR / rel_src
            tpl_dst = target_dir / destination / tpl_src.name
            tpl_dst.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(tpl_src, tpl_dst)
            print(f"[build_exe] Copied runtime template -> {tpl_dst}")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Build standalone Galaapk.exe with PyInstaller.")
    parser.add_argument("--onedir", action="store_true", help="Build a folder distribution instead of a single .exe")
    parser.add_argument("--console", action="store_true", help="Keep a console window attached for debugging")
    parser.add_argument(
        "--include-templates",
        action="store_true",
        help="Bundle templates/hiraku.apk inside the exe (fully self-contained)",
    )
    parser.add_argument("--icon", help="Optional .ico icon path for Galaapk.exe")
    parser.add_argument("--clean", action="store_true", help="Clean PyInstaller cache before building")
    parser.add_argument("--check", action="store_true", help="Validate project files and print build command without running")
    args = parser.parse_args(argv)

    ok, issues = check_environment()
    if not ok:
        print("[build_exe] Environment check failed:")
        for item in issues:
            print(f"  - {item}")
        return 1

    cmd = build_pyinstaller_command(
        onefile=not args.onedir,
        console=args.console,
        include_templates=args.include_templates,
        icon_path=args.icon,
        clean=args.clean,
    )

    has_pyinstaller = importlib.util.find_spec("PyInstaller") is not None
    print(f"[build_exe] Entry script : {ENTRY_SCRIPT}")
    print(f"[build_exe] PyInstaller  : {'installed' if has_pyinstaller else 'NOT installed (pip install pyinstaller)'}")
    print(f"[build_exe] Command      : {' '.join(cmd)}")

    if args.check:
        print("[build_exe] Check passed.")
        return 0

    if not has_pyinstaller:
        print("[build_exe] Error: PyInstaller is not installed. Run `pip install pyinstaller` and retry.")
        return 2

    res = subprocess.run(cmd, cwd=str(BASE_DIR))
    if res.returncode != 0:
        print(f"[build_exe] PyInstaller exited with code {res.returncode}")
        return res.returncode

    out_dir = DIST_DIR if not args.onedir else (DIST_DIR / APP_NAME)
    copy_external_runtime_assets(out_dir, include_templates=args.include_templates)
    exe_path = out_dir / f"{APP_NAME}.exe"
    print(f"[build_exe] Build complete: {exe_path}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
