"""Galaapk Desktop GUI Application (Modern Anime Dual-Mode Edition).

Dual-Mode Architecture:
- Simple Mode (Default): Foolproof one-click workflow with automatic engine/encoding/
  encryption detection, silent-stability-first policy, ADB live device recommendation,
  phone model presets, and one-click Hiraku APK conversion.
- Advanced Mode: Manual override of Hiraku APK settings and diagnostics.
"""
from __future__ import annotations

import json
import os
import subprocess
import sys
import threading
import urllib.parse
from datetime import datetime
from typing import Any, Callable, Dict, List, Optional

import tkinter as tk
from tkinter import filedialog, messagebox, scrolledtext, ttk

from galaapk.anime_ui import (
    FONT_FAMILY,
    PALETTE,
    configure_anime_ttk_styles,
    load_circular_mascot,
    make_badge,
    make_card,
    make_gradient_banner,
    resolve_asset_path,
)
from galaapk.pipeline import (
    AnalysisResult,
    ConversionConfig,
    ConversionResult,
    CrashServerController,
    DEFAULT_CRASH_SERVER_URL,
    DEFAULT_OUTPUT_DIR,
    DEFAULT_TEMPLATE,
    OUTPUT_SUFFIXES,
    DeployResult,
    DeviceSummary,
    ErrorDiagnostic,
    analyze_game,
    classify_exception,
    collect_android_report,
    default_output_path,
    deploy_apk_to_device,
    export_diagnostic_report,
    probe_connected_devices,
    resolve_game_directory,
    run_conversion,
    upload_diagnostic_report,
)
from galaapk.smart_recommend import (
    DEVICE_PRESETS,
    SmartPlan,
    compute_smart_plan,
)

DEFAULT_BROWSE_DIR = r"f:\gal" if os.path.isdir(r"f:\gal") else os.path.expanduser("~")
MODE_LABELS = {"apk": "Hiraku APK"}


def _enable_windows_dpi_awareness() -> None:
    if sys.platform == "win32":
        try:
            import ctypes
            ctypes.windll.shcore.SetProcessDpiAwareness(1)
        except Exception:
            pass


def _format_size(num_bytes: int) -> str:
    if num_bytes < 1024:
        return f"{num_bytes} B"
    if num_bytes < 1024 * 1024:
        return f"{num_bytes / 1024:.1f} KB"
    if num_bytes < 1024 * 1024 * 1024:
        return f"{num_bytes / (1024 * 1024):.1f} MB"
    return f"{num_bytes / (1024 * 1024 * 1024):.2f} GB"


class GalaapkApp:
    """Main desktop GUI controller with modern anime dual-mode UI and never-crash hooks."""

    def __init__(self, root: tk.Tk) -> None:
        self.root = root
        self.root.title("Galaapk")
        self.root.geometry("1160x820")
        self.root.minsize(980, 680)
        self._apply_window_icon()

        # Core state
        self.current_analysis: Optional[AnalysisResult] = None
        self.last_conversion: Optional[ConversionResult] = None
        self.devices: List[DeviceSummary] = []
        self.current_diagnostic: Optional[ErrorDiagnostic] = None
        self.current_plan: Optional[SmartPlan] = None
        self.simple_format_override: Optional[str] = None
        self.active_page: str = "simple"
        self.log_history: List[str] = []
        self.busy = False
        self.crash_server = CrashServerController()

        # Keep PhotoImage references alive
        self._img_refs: List[Any] = []
        self._nav_buttons: Dict[str, tk.Button] = {}
        self._pages: Dict[str, tk.Frame] = {}
        self._simple_device_entries: List[tuple[str, Any]] = []  # ("adb", DeviceSummary) or ("preset", preset_id)

        # Shared Tk Variables (seamlessly synchronized between Simple & Advanced modes)
        self.var_game_dir = tk.StringVar()
        self.var_output_mode = tk.StringVar(value="apk")
        self.var_app_name = tk.StringVar()
        self.var_package_id = tk.StringVar()
        self.var_icon_path = tk.StringVar()
        self.var_output_path = tk.StringVar()
        self.var_abis = {
            abi: tk.BooleanVar(value=abi == "arm64-v8a")
            for abi in ("arm64-v8a",)
        }
        self.var_orientation = tk.StringVar(value="sensorLandscape")
        self.var_custom_font = tk.StringVar()
        self.var_control_preset = tk.StringVar(value="standard")
        self.var_script_encoding = tk.StringVar(value="自动")
        self.var_lossless = tk.BooleanVar(value=True)
        self.var_crash_url = tk.StringVar(value=DEFAULT_CRASH_SERVER_URL)

        # Device & status vars
        self.var_device_choice = tk.StringVar(value="未检测设备")
        self.var_simple_target = tk.StringVar()
        self.var_simple_device_badge = tk.StringVar(value="📱 通用手机兼容")
        self.var_simple_device_desc = tk.StringVar(value="默认手机端兼容优先（arm64-v8a · 锁定横屏），插上手机可自动切换 ADB 实时新推荐")
        self.var_adb_sidebar_badge = tk.StringVar(value="⚪ 未连 ADB 真机")
        self.var_status = tk.StringVar(value="请选择游戏目录")
        self.var_server_status = tk.StringVar(value="报错服务: 未启动")

        # Analysis display vars
        self.var_engine = tk.StringVar(value="等待导入")
        self.var_size = tk.StringVar(value="-")
        self.var_encryption = tk.StringVar(value="-")
        self.var_encodings = tk.StringVar(value="-")
        self.var_fonts = tk.StringVar(value="-")
        self.var_device_detail = tk.StringVar(value="点击「检测手机配置 (ADB)」自动获取已连接设备参数并生成推荐配置")

        # Error diagnostic vars
        self.var_err_code = tk.StringVar(value="无错误")
        self.var_err_title = tk.StringVar(value="-")
        self.var_err_reason = tk.StringVar(value="-")
        self.var_err_suggestion = tk.StringVar(value="-")
        self.var_upload_status = tk.StringVar(value="")

        configure_anime_ttk_styles(self.root)
        self._build_ui()
        self._rebuild_simple_device_choices()
        self._refresh_smart_plan()
        self._install_global_exception_hooks()
        self.root.protocol("WM_DELETE_WINDOW", self._on_close)

    def _apply_window_icon(self) -> None:
        try:
            ico = resolve_asset_path("assets/app_icon.ico")
            if ico.is_file() and sys.platform == "win32":
                self.root.iconbitmap(default=str(ico))
        except Exception:
            pass

    # ------------------------------------------------------------------
    # Modern Anime Two-Column Shell
    # ------------------------------------------------------------------

    def _build_ui(self) -> None:
        p = PALETTE

        # Main horizontal split: Left Sidebar + Right Content
        shell = tk.Frame(self.root, bg=p["bg"])
        shell.pack(fill="both", expand=True)

        self._build_sidebar(shell)

        right_col = tk.Frame(shell, bg=p["bg"])
        right_col.pack(side="left", fill="both", expand=True)

        self.page_container = tk.Frame(right_col, bg=p["bg"])
        self.page_container.pack(fill="both", expand=True, padx=16, pady=(14, 6))

        # Build all 5 pages
        self._pages["simple"] = tk.Frame(self.page_container, bg=p["bg"])
        self._pages["advanced"] = tk.Frame(self.page_container, bg=p["bg"])
        self._pages["log"] = tk.Frame(self.page_container, bg=p["bg"])
        self._pages["error"] = tk.Frame(self.page_container, bg=p["bg"])
        self._pages["reports"] = tk.Frame(self.page_container, bg=p["bg"])

        self._build_simple_page(self._pages["simple"])
        self._build_advanced_page(self._pages["advanced"])
        self._build_log_page(self._pages["log"])
        self._build_error_page(self._pages["error"])
        self._build_reports_page(self._pages["reports"])

        # Bottom Status & Progress Strip
        bottom = tk.Frame(
            right_col,
            bg=p["card_bg"],
            highlightbackground=p["card_border"],
            highlightthickness=1,
            padx=16,
            pady=8,
        )
        bottom.pack(fill="x", padx=16, pady=(0, 12))

        self.progress = ttk.Progressbar(
            bottom,
            style="Anime.Horizontal.TProgressbar",
            mode="determinate",
            maximum=100,
            length=220,
        )
        self.progress.pack(side="left", padx=(0, 12))

        tk.Label(
            bottom,
            textvariable=self.var_status,
            bg=p["card_bg"],
            fg=p["text"],
            font=(FONT_FAMILY, 9),
            anchor="w",
        ).pack(side="left", fill="x", expand=True)

        self.switch_page("simple")

    def _build_sidebar(self, parent: tk.Frame) -> None:
        p = PALETTE
        sidebar = tk.Frame(
            parent,
            bg=p["sidebar_bg"],
            width=206,
            highlightbackground=p["card_border"],
            highlightthickness=1,
        )
        sidebar.pack(side="left", fill="y")
        sidebar.pack_propagate(False)

        # Mascot Avatar & Brand Header
        brand = tk.Frame(sidebar, bg=p["sidebar_bg"], pady=18)
        brand.pack(fill="x")

        mascot_img = load_circular_mascot(size=86)
        if mascot_img is not None:
            self._img_refs.append(mascot_img)
            tk.Label(brand, image=mascot_img, bg=p["sidebar_bg"]).pack()

        tk.Label(
            brand,
            text="Galaapk",
            bg=p["sidebar_bg"],
            fg=p["text"],
            font=(FONT_FAMILY, 13, "bold"),
        ).pack(pady=(8, 3))

        make_badge(
            brand,
            text="Galgame 安卓打包工具",
            bg=p["pink_soft"],
            fg=p["pink"],
            border=p["pink_border"],
        ).pack()

        # Subtle divider
        tk.Frame(sidebar, bg=p["card_border"], height=1).pack(fill="x", padx=18, pady=(6, 12))

        # Navigation Pills
        nav_items = [
            ("simple", "✨  简易一键"),
            ("advanced", "⚙️  高级模式"),
            ("log", "📜  运行日志"),
            ("error", "🩺  错误诊断"),
            ("reports", "☁️  报错记录"),
        ]
        nav_wrap = tk.Frame(sidebar, bg=p["sidebar_bg"], padx=12)
        nav_wrap.pack(fill="x")

        for key, label in nav_items:
            btn = tk.Button(
                nav_wrap,
                text=label,
                anchor="w",
                padx=16,
                pady=10,
                bd=0,
                relief="flat",
                cursor="hand2",
                font=(FONT_FAMILY, 10, "bold" if key == "simple" else "normal"),
                bg=p["sidebar_bg"],
                fg=p["text"],
                activebackground=p["pink_soft"],
                activeforeground=p["pink"],
                command=self._safe(lambda k=key: self.switch_page(k)),
            )
            btn.pack(fill="x", pady=3)
            self._nav_buttons[key] = btn

        # Spacer
        tk.Frame(sidebar, bg=p["sidebar_bg"]).pack(fill="both", expand=True)

        # Bottom Device & Server Mini Status Card
        foot = tk.Frame(
            sidebar,
            bg=p["bg"],
            highlightbackground=p["card_border"],
            highlightthickness=1,
            padx=10,
            pady=10,
        )
        foot.pack(fill="x", padx=12, pady=12)

        self.lbl_adb_mini = tk.Label(
            foot,
            textvariable=self.var_adb_sidebar_badge,
            bg=p["bg"],
            fg=p["muted"],
            font=(FONT_FAMILY, 8, "bold"),
            anchor="w",
        )
        self.lbl_adb_mini.pack(fill="x", pady=(0, 6))

        tk.Label(
            foot,
            textvariable=self.var_server_status,
            bg=p["bg"],
            fg=p["muted"],
            font=(FONT_FAMILY, 8),
            anchor="w",
        ).pack(fill="x", pady=(0, 6))

        self.btn_server_toggle = tk.Button(
            foot,
            text="启动报错服务端",
            bg="#FFFFFF",
            fg=p["blue"],
            activebackground=p["blue_soft"],
            activeforeground=p["blue_hover"],
            font=(FONT_FAMILY, 8, "bold"),
            relief="solid",
            bd=1,
            cursor="hand2",
            pady=4,
            command=self._safe(self.toggle_crash_server),
        )
        self.btn_server_toggle.pack(fill="x")

    def switch_page(self, key: str) -> None:
        if key not in self._pages:
            return
        self.active_page = key
        for k, frame in self._pages.items():
            if k == key:
                frame.pack(fill="both", expand=True)
            else:
                frame.pack_forget()

        p = PALETTE
        for k, btn in self._nav_buttons.items():
            if k == key:
                btn.configure(
                    bg=p["pink_soft"],
                    fg=p["pink"],
                    font=(FONT_FAMILY, 10, "bold"),
                )
            else:
                btn.configure(
                    bg=p["sidebar_bg"],
                    fg=p["text"],
                    font=(FONT_FAMILY, 10, "normal"),
                )
        if key == "reports":
            self.refresh_server_reports()

    # ------------------------------------------------------------------
    # Page 1: Simple Mode (Foolproof One-Click Anime Pan-Parser Style)
    # ------------------------------------------------------------------

    def _build_simple_page(self, parent: tk.Frame) -> None:
        p = PALETTE
        canvas = tk.Canvas(parent, bg=p["bg"], highlightthickness=0)
        vbar = ttk.Scrollbar(parent, orient="vertical", command=canvas.yview)
        body = tk.Frame(canvas, bg=p["bg"])

        body.bind("<Configure>", lambda _e: canvas.configure(scrollregion=canvas.bbox("all")))
        win_id = canvas.create_window((0, 0), window=body, anchor="nw")
        canvas.bind("<Configure>", lambda e: canvas.itemconfigure(win_id, width=e.width))
        canvas.configure(yscrollcommand=vbar.set)
        canvas.pack(side="left", fill="both", expand=True)
        vbar.pack(side="right", fill="y")

        # --- Hero Sakura-Sky Gradient Banner ---
        hero_wrap = tk.Frame(body, bg=p["bg"])
        hero_wrap.pack(fill="x", pady=(0, 12))
        hero_canvas = tk.Canvas(hero_wrap, height=96, bg=p["bg"], highlightthickness=0)
        hero_canvas.pack(fill="x")

        def _redraw_hero(event: Any = None) -> None:
            w = max(480, hero_canvas.winfo_width() if event is None else event.width)
            h = 96
            hero_canvas.delete("all")
            grad = make_gradient_banner(w, h)
            if grad is not None:
                hero_canvas._grad_ref = grad  # type: ignore[attr-defined]
                hero_canvas.create_image(0, 0, anchor="nw", image=grad)
            else:
                hero_canvas.create_rectangle(0, 0, w, h, fill=p["pink"], outline="")
            hero_canvas.create_text(
                24, 30,
                anchor="w",
                text="✨ 导入即自动识别 · 手动选择输出格式",
                fill="#FFFFFF",
                font=(FONT_FAMILY, 14, "bold"),
            )
            hero_canvas.create_text(
                24, 62,
                anchor="w",
                text="🛡️ 隐形稳定最高优先   ·   📱 默认手机端兼容为主   ·   💎 原画质无损第二",
                fill="#FFF5FA",
                font=(FONT_FAMILY, 9, "bold"),
            )

        hero_canvas.bind("<Configure>", _redraw_hero)
        self.root.after(50, _redraw_hero)

        # --- Card 1: Clean Pan-Parser Style Import Bar ---
        c_import = make_card(body, padx=16, pady=14)
        c_import.pack(fill="x", pady=(0, 12))
        ib = c_import.body  # type: ignore[attr-defined]

        hdr1 = tk.Frame(ib, bg=p["card_bg"])
        hdr1.pack(fill="x", pady=(0, 8))
        tk.Label(
            hdr1, text="① 导入游戏目录", bg=p["card_bg"], fg=p["text"], font=(FONT_FAMILY, 11, "bold")
        ).pack(side="left")
        make_badge(hdr1, "自动识别引擎 · 编码 · 加密 · 体积", bg=p["blue_soft"], fg=p["blue"]).pack(side="left", padx=(10, 0))

        row_in = tk.Frame(ib, bg=p["card_bg"])
        row_in.pack(fill="x")
        entry_dir = tk.Entry(
            row_in,
            textvariable=self.var_game_dir,
            bg=p["input_bg"],
            fg=p["text"],
            font=(FONT_FAMILY, 10),
            relief="solid",
            bd=1,
            highlightthickness=1,
            highlightbackground=p["card_border"],
            highlightcolor=p["pink"],
        )
        entry_dir.pack(side="left", fill="x", expand=True, ipady=6, padx=(0, 8))
        entry_dir.bind("<Return>", self._safe(lambda _event: self.start_analysis()))

        ttk.Button(row_in, text="📂 导入目录", style="Sky.TButton", command=self._safe(self.browse_game_dir)).pack(
            side="left", padx=(0, 6)
        )
        ttk.Button(row_in, text="📄 选文件", style="Action.TButton", command=self._safe(self.browse_game_file)).pack(
            side="left", padx=(0, 6)
        )
        ttk.Button(row_in, text="🔍 重新识别", style="Action.TButton", command=self._safe(self.start_analysis)).pack(
            side="left"
        )

        tk.Label(
            ib,
            text="支持 KiriKiri2/Z、NScripter、Artemis 和部分 RPG Maker 引擎",
            bg=p["card_bg"],
            fg=p["muted"],
            font=(FONT_FAMILY, 8),
        ).pack(anchor="w", pady=(6, 0))

        # --- Card 2: Target Phone Model / ADB Live New Recommendation ---
        c_dev = make_card(body, padx=16, pady=14)
        c_dev.pack(fill="x", pady=(0, 12))
        db = c_dev.body  # type: ignore[attr-defined]

        hdr2 = tk.Frame(db, bg=p["card_bg"])
        hdr2.pack(fill="x", pady=(0, 8))
        tk.Label(
            hdr2, text="② 目标手机适配", bg=p["card_bg"], fg=p["text"], font=(FONT_FAMILY, 11, "bold")
        ).pack(side="left")

        self.lbl_simple_dev_badge = tk.Label(
            hdr2,
            textvariable=self.var_simple_device_badge,
            bg=p["blue_soft"],
            fg=p["blue"],
            font=(FONT_FAMILY, 8, "bold"),
            padx=9,
            pady=3,
        )
        self.lbl_simple_dev_badge.pack(side="left", padx=(10, 0))

        ttk.Button(
            hdr2, text="🔄 检测 ADB 真机", style="Action.TButton", command=self._safe(self.start_device_probe)
        ).pack(side="right")

        self.cmb_simple_target = ttk.Combobox(
            db,
            textvariable=self.var_simple_target,
            state="readonly",
            font=(FONT_FAMILY, 9),
        )
        self.cmb_simple_target.pack(fill="x", pady=(0, 6))
        self.cmb_simple_target.bind("<<ComboboxSelected>>", self._safe(self._on_simple_target_changed))

        tk.Label(
            db,
            textvariable=self.var_simple_device_desc,
            bg=p["card_bg"],
            fg=p["muted"],
            font=(FONT_FAMILY, 8),
            anchor="w",
            justify="left",
            wraplength=860,
        ).pack(fill="x")

        # --- Card 3: Auto-Detection & Smart Allocation Result ---
        c_res = make_card(body, padx=16, pady=14)
        c_res.pack(fill="x", pady=(0, 12))
        rb = c_res.body  # type: ignore[attr-defined]

        hdr3 = tk.Frame(rb, bg=p["card_bg"])
        hdr3.pack(fill="x", pady=(0, 10))
        tk.Label(
            hdr3, text="③ 选择输出格式", bg=p["card_bg"], fg=p["text"], font=(FONT_FAMILY, 11, "bold")
        ).pack(side="left")

        # 4 Pastel Info Chips
        chips = tk.Frame(rb, bg=p["card_bg"])
        chips.pack(fill="x", pady=(0, 10))
        for col_idx, (title, var, bg_c, fg_c) in enumerate([
            ("🎮 检测引擎", self.var_engine, p["pink_soft"], p["pink"]),
            ("📦 游戏体积", self.var_size, p["blue_soft"], p["blue"]),
            ("🔐 封包状态", self.var_encryption, p["violet_soft"], p["violet"]),
            ("🔤 文本编码", self.var_encodings, p["mint_soft"], p["mint"]),
        ]):
            chips.columnconfigure(col_idx, weight=1, uniform="chip")
            box = tk.Frame(chips, bg=bg_c, padx=10, pady=8)
            box.grid(row=0, column=col_idx, sticky="nsew", padx=(0 if col_idx == 0 else 8, 0))
            tk.Label(box, text=title, bg=bg_c, fg=fg_c, font=(FONT_FAMILY, 8, "bold")).pack(anchor="w")
            tk.Label(
                box,
                textvariable=var,
                bg=bg_c,
                fg=p["text"],
                font=(FONT_FAMILY, 9, "bold"),
                wraplength=190,
                justify="left",
            ).pack(anchor="w", pady=(2, 0))

        # Stability / Compatibility Dynamic Badges Row
        self.frame_stability_badges = tk.Frame(rb, bg=p["card_bg"])
        self.frame_stability_badges.pack(fill="x", pady=(0, 10))

        # Target selection is shared with Advanced Mode.
        fmt_row = tk.Frame(rb, bg=p["card_bg"])
        fmt_row.pack(fill="x", pady=(0, 10))
        tk.Label(
            fmt_row,
            text="输出格式",
            bg=p["card_bg"],
            fg=p["text"],
            font=(FONT_FAMILY, 9, "bold"),
        ).pack(side="left", padx=(0, 8))
        self.cmb_simple_format = ttk.Combobox(fmt_row, state="readonly")
        self.cmb_simple_format.pack(side="left", fill="x", expand=True)
        self.cmb_simple_format.bind("<<ComboboxSelected>>", self._safe(self._on_simple_format_changed))

        # Plain-Chinese Recommendation Reason Box
        self.txt_simple_reason = tk.Text(
            rb,
            height=3,
            bg=p["input_bg"],
            fg=p["text"],
            font=(FONT_FAMILY, 9),
            relief="solid",
            bd=1,
            highlightthickness=0,
            padx=10,
            pady=6,
            wrap="word",
        )
        self.txt_simple_reason.pack(fill="x")
        self.txt_simple_reason.configure(state="disabled")

        # --- Card 4: Big One-Click Action Bar ---
        c_act = make_card(body, padx=16, pady=14)
        c_act.pack(fill="x", pady=(0, 8))
        ab = c_act.body  # type: ignore[attr-defined]

        self.btn_simple_build = tk.Button(
            ab,
            text="✨ 请先导入游戏目录",
            bg=p["pink"],
            fg="#FFFFFF",
            activebackground=p["pink_hover"],
            activeforeground="#FFFFFF",
            disabledforeground="#FFFFFF",
            font=(FONT_FAMILY, 11, "bold"),
            padx=26,
            pady=11,
            bd=0,
            relief="flat",
            cursor="hand2",
            command=self._safe(self._start_simple_conversion),
        )
        self.btn_simple_build.pack(side="left", padx=(0, 10))

        self.btn_simple_deploy = ttk.Button(
            ab,
            text="📲 安装到手机（可选）",
            style="Sky.TButton",
            command=self._safe(self.start_adb_deploy),
        )
        self.btn_simple_deploy.pack(side="left", padx=(0, 8))

        ttk.Button(
            ab, text="📁 打开输出目录", style="Action.TButton", command=self._safe(self.open_output_folder)
        ).pack(side="left", padx=(0, 8))

        tk.Button(
            ab,
            text="⚙️ 高级模式自定义 →",
            bg=p["card_bg"],
            fg=p["violet"],
            activebackground=p["violet_soft"],
            activeforeground=p["violet"],
            font=(FONT_FAMILY, 9, "bold"),
            bd=0,
            cursor="hand2",
            padx=10,
            pady=6,
            command=self._safe(lambda: self.switch_page("advanced")),
        ).pack(side="right")

    # ------------------------------------------------------------------
    # Page 2: Advanced Mode (Full Original Custom Controls Preserved)
    # ------------------------------------------------------------------

    def _build_advanced_page(self, parent: tk.Frame) -> None:
        p = PALETTE
        canvas = tk.Canvas(parent, bg=p["bg"], highlightthickness=0)
        vbar = ttk.Scrollbar(parent, orient="vertical", command=canvas.yview)
        scroll_frame = tk.Frame(canvas, bg=p["bg"])

        scroll_frame.bind("<Configure>", lambda _e: canvas.configure(scrollregion=canvas.bbox("all")))
        win_id = canvas.create_window((0, 0), window=scroll_frame, anchor="nw")
        canvas.bind("<Configure>", lambda e: canvas.itemconfigure(win_id, width=e.width))
        canvas.configure(yscrollcommand=vbar.set)
        canvas.pack(side="left", fill="both", expand=True)
        vbar.pack(side="right", fill="y")

        # Top notice strip
        top_bar = make_card(scroll_frame, padx=14, pady=10)
        top_bar.pack(fill="x", pady=(0, 10))
        tb = top_bar.body  # type: ignore[attr-defined]
        tk.Label(
            tb,
            text="⚙️ 高级模式 — 完整手动参数自定义（与简易模式实时同步）",
            bg=p["card_bg"],
            fg=p["text"],
            font=(FONT_FAMILY, 10, "bold"),
        ).pack(side="left")
        ttk.Button(
            tb,
            text="✨ 返回简易一键模式",
            style="Action.TButton",
            command=self._safe(lambda: self.switch_page("simple")),
        ).pack(side="right")

        # --- Section 1: Game Import & Full Analysis ---
        sec_import = ttk.LabelFrame(scroll_frame, text=" 一、通用游戏导入与详细分析 ", padding=10)
        sec_import.pack(fill="x", pady=(0, 10))

        row_dir = tk.Frame(sec_import, bg=p["card_bg"])
        row_dir.pack(fill="x")
        ttk.Label(row_dir, text="游戏目录:", style="Card.TLabel").pack(side="left", padx=(0, 6))
        entry_dir = ttk.Entry(row_dir, textvariable=self.var_game_dir)
        entry_dir.pack(side="left", fill="x", expand=True, padx=(0, 6))
        entry_dir.bind("<Return>", self._safe(lambda _event: self.start_analysis()))
        ttk.Button(row_dir, text="浏览目录...", style="Action.TButton", command=self._safe(self.browse_game_dir)).pack(
            side="left", padx=(0, 6)
        )
        ttk.Button(row_dir, text="选择文件...", style="Action.TButton", command=self._safe(self.browse_game_file)).pack(
            side="left", padx=(0, 6)
        )
        ttk.Button(row_dir, text="分析游戏", style="Sky.TButton", command=self._safe(self.start_analysis)).pack(side="left")

        grid_info = tk.Frame(sec_import, bg=p["card_bg"])
        grid_info.pack(fill="x", pady=(8, 0))
        grid_info.columnconfigure(1, weight=1)
        grid_info.columnconfigure(3, weight=1)

        ttk.Label(grid_info, text="检测引擎:", style="CardBold.TLabel").grid(row=0, column=0, sticky="w", padx=(0, 6), pady=2)
        ttk.Label(grid_info, textvariable=self.var_engine, style="Card.TLabel").grid(row=0, column=1, sticky="w", pady=2)
        ttk.Label(grid_info, text="游戏总大小:", style="CardBold.TLabel").grid(row=0, column=2, sticky="w", padx=(16, 6), pady=2)
        ttk.Label(grid_info, textvariable=self.var_size, style="Card.TLabel").grid(row=0, column=3, sticky="w", pady=2)

        ttk.Label(grid_info, text="XP3/归档状态:", style="CardBold.TLabel").grid(row=1, column=0, sticky="w", padx=(0, 6), pady=2)
        ttk.Label(grid_info, textvariable=self.var_encryption, style="Card.TLabel").grid(row=1, column=1, sticky="w", pady=2)
        ttk.Label(grid_info, text="检测编码:", style="CardBold.TLabel").grid(row=1, column=2, sticky="w", padx=(16, 6), pady=2)
        ttk.Label(grid_info, textvariable=self.var_encodings, style="Card.TLabel").grid(row=1, column=3, sticky="w", pady=2)

        ttk.Label(grid_info, text="内置字体:", style="CardBold.TLabel").grid(row=2, column=0, sticky="w", padx=(0, 6), pady=2)
        ttk.Label(grid_info, textvariable=self.var_fonts, style="Card.TLabel").grid(row=2, column=1, columnspan=3, sticky="w", pady=2)

        self.txt_warnings = tk.Text(
            sec_import, height=3, bg=p["amber_soft"], fg="#92400E", font=(FONT_FAMILY, 9), relief="solid", bd=1
        )
        self.txt_warnings.pack(fill="x", pady=(6, 0))
        self.txt_warnings.insert("1.0", "兼容性提示：选择游戏目录后将自动分析引擎、加密、编码与插件兼容性。")
        self.txt_warnings.configure(state="disabled")

        sec_mode = ttk.LabelFrame(scroll_frame, text=" 二、输出 ", padding=10)
        sec_mode.pack(fill="x", pady=(0, 10))
        ttk.Label(sec_mode, text="Hiraku APK · ARM64 · 视觉小说对话预览").pack(anchor="w")

        # --- Section 3: Auto Device Detection (ADB) ---
        sec_dev = ttk.LabelFrame(scroll_frame, text=" 三、手机设备自动检测 (ADB) ", padding=10)
        sec_dev.pack(fill="x", pady=(0, 10))

        row_dev = tk.Frame(sec_dev, bg=p["card_bg"])
        row_dev.pack(fill="x")
        ttk.Button(row_dev, text="检测手机配置 (ADB)", style="Action.TButton", command=self._safe(self.start_device_probe)).pack(
            side="left", padx=(0, 8)
        )
        self.cmb_devices = ttk.Combobox(row_dev, textvariable=self.var_device_choice, state="readonly")
        self.cmb_devices.pack(side="left", fill="x", expand=True)
        self.cmb_devices.bind("<<ComboboxSelected>>", self._safe(self._on_device_selected))

        ttk.Label(sec_dev, textvariable=self.var_device_detail, style="CardMuted.TLabel", wraplength=900).pack(
            anchor="w", pady=(6, 0)
        )

        # --- Section 4: Full User Overrides ---
        sec_cfg = ttk.LabelFrame(scroll_frame, text=" 四、详细参数设置 (所有参数均可自由覆盖) ", padding=10)
        sec_cfg.pack(fill="x", pady=(0, 10))
        sec_cfg.columnconfigure(1, weight=1)
        sec_cfg.columnconfigure(3, weight=1)

        ttk.Label(sec_cfg, text="应用名称:", style="Card.TLabel").grid(row=0, column=0, sticky="w", pady=4, padx=(0, 6))
        ttk.Entry(sec_cfg, textvariable=self.var_app_name).grid(row=0, column=1, sticky="ew", pady=4, padx=(0, 14))
        ttk.Label(sec_cfg, text="包名 (Package ID):", style="Card.TLabel").grid(row=0, column=2, sticky="w", pady=4, padx=(0, 6))
        ttk.Entry(sec_cfg, textvariable=self.var_package_id).grid(row=0, column=3, sticky="ew", pady=4)

        ttk.Label(sec_cfg, text="自定义图标:", style="Card.TLabel").grid(row=1, column=0, sticky="w", pady=4, padx=(0, 6))
        f_icon = tk.Frame(sec_cfg, bg=p["card_bg"])
        f_icon.grid(row=1, column=1, sticky="ew", pady=4, padx=(0, 14))
        ttk.Entry(f_icon, textvariable=self.var_icon_path).pack(side="left", fill="x", expand=True, padx=(0, 4))
        ttk.Button(f_icon, text="选择", width=6, style="Action.TButton", command=self._safe(self.browse_icon)).pack(side="left")

        ttk.Label(sec_cfg, text="输出路径:", style="Card.TLabel").grid(row=1, column=2, sticky="w", pady=4, padx=(0, 6))
        f_out = tk.Frame(sec_cfg, bg=p["card_bg"])
        f_out.grid(row=1, column=3, sticky="ew", pady=4)
        ttk.Entry(f_out, textvariable=self.var_output_path).pack(side="left", fill="x", expand=True, padx=(0, 4))
        ttk.Button(f_out, text="选择", width=6, style="Action.TButton", command=self._safe(self.browse_output)).pack(side="left")

        ttk.Label(sec_cfg, text="目标架构 (ABI):", style="Card.TLabel").grid(row=2, column=0, sticky="w", pady=4, padx=(0, 6))
        f_abi = tk.Frame(sec_cfg, bg=p["card_bg"])
        f_abi.grid(row=2, column=1, sticky="w", pady=4, padx=(0, 14))
        for abi, var in self.var_abis.items():
            ttk.Checkbutton(f_abi, text=abi, variable=var).pack(side="left", padx=(0, 8))

        ttk.Label(sec_cfg, text="屏幕方向锁定:", style="Card.TLabel").grid(row=2, column=2, sticky="w", pady=4, padx=(0, 6))
        ttk.Combobox(
            sec_cfg, textvariable=self.var_orientation, values=["sensorLandscape", "auto"], state="readonly"
        ).grid(row=2, column=3, sticky="ew", pady=4)

        ttk.Label(sec_cfg, text="自定义字体:", style="Card.TLabel").grid(row=3, column=0, sticky="w", pady=4, padx=(0, 6))
        f_font = tk.Frame(sec_cfg, bg=p["card_bg"])
        f_font.grid(row=3, column=1, sticky="ew", pady=4, padx=(0, 14))
        ttk.Entry(f_font, textvariable=self.var_custom_font).pack(side="left", fill="x", expand=True, padx=(0, 4))
        ttk.Button(f_font, text="选择", width=6, style="Action.TButton", command=self._safe(self.browse_font)).pack(side="left")

        ttk.Label(sec_cfg, text="PC 触控映射方案:", style="Card.TLabel").grid(row=3, column=2, sticky="w", pady=4, padx=(0, 6))
        ttk.Combobox(
            sec_cfg, textvariable=self.var_control_preset, values=["standard", "rpg_slg"], state="readonly"
        ).grid(row=3, column=3, sticky="ew", pady=4)

        ttk.Checkbutton(
            sec_cfg,
            text="无损原画质模式 (禁止压缩图片/视频/音频，保留原始分辨率)",
            variable=self.var_lossless,
        ).grid(row=4, column=0, columnspan=2, sticky="w", pady=6)

        ttk.Label(sec_cfg, text="报错服务端 URL:", style="Card.TLabel").grid(row=4, column=2, sticky="w", pady=6, padx=(0, 6))
        ttk.Entry(sec_cfg, textvariable=self.var_crash_url).grid(row=4, column=3, sticky="ew", pady=6)

        ttk.Label(sec_cfg, text="IR 源脚本编码:", style="Card.TLabel").grid(row=5, column=0, sticky="w", pady=4)
        ttk.Combobox(
            sec_cfg,
            textvariable=self.var_script_encoding,
            state="readonly",
            values=["自动", "cp932", "gbk", "gb18030", "utf-8-sig", "utf-16", "utf-16-le", "utf-16-be"],
        ).grid(row=5, column=1, sticky="ew", pady=4, padx=(0, 14))

        # --- Action Bar ---
        act_bar = tk.Frame(scroll_frame, bg=p["bg"], pady=6)
        act_bar.pack(fill="x")

        self.btn_build = ttk.Button(
            act_bar, text="开始转换 / 构建", style="Primary.TButton", command=self._safe(self.start_conversion)
        )
        self.btn_build.pack(side="left", padx=(0, 10))

        self.btn_deploy = ttk.Button(
            act_bar, text="安装到手机（可选）", style="Action.TButton", command=self._safe(self.start_adb_deploy)
        )
        self.btn_deploy.pack(side="left", padx=(0, 10))

        ttk.Button(
            act_bar, text="打开输出目录", style="Action.TButton", command=self._safe(self.open_output_folder)
        ).pack(side="left")

    # ------------------------------------------------------------------
    # Page 3: Log Console
    # ------------------------------------------------------------------

    def _build_log_page(self, parent: tk.Frame) -> None:
        p = PALETTE
        card = make_card(parent, padx=14, pady=12)
        card.pack(fill="both", expand=True)
        body = card.body  # type: ignore[attr-defined]

        bar = tk.Frame(body, bg=p["card_bg"])
        bar.pack(fill="x", pady=(0, 8))
        tk.Label(
            bar, text="📜 实时转换与 ADB 调试日志", bg=p["card_bg"], fg=p["text"], font=(FONT_FAMILY, 11, "bold")
        ).pack(side="left")
        ttk.Button(bar, text="清空日志", style="Action.TButton", command=self._safe(self.clear_logs)).pack(
            side="right", padx=(6, 0)
        )
        ttk.Button(bar, text="导出日志", style="Action.TButton", command=self._safe(self.save_logs)).pack(side="right")

        self.txt_log = scrolledtext.ScrolledText(
            body, bg=p["log_bg"], fg=p["log_fg"], font=("Consolas", 9), insertbackground="#FFFFFF", relief="flat"
        )
        self.txt_log.pack(fill="both", expand=True)
        self.txt_log.tag_configure("info", foreground="#E2E8F0")
        self.txt_log.tag_configure("success", foreground="#4ADE80")
        self.txt_log.tag_configure("warn", foreground="#FBBF24")
        self.txt_log.tag_configure("error", foreground="#FB7185")

    # ------------------------------------------------------------------
    # Page 4: Error Diagnostic Center
    # ------------------------------------------------------------------

    def _build_error_page(self, parent: tk.Frame) -> None:
        p = PALETTE
        card = make_card(parent, padx=16, pady=14)
        card.pack(fill="both", expand=True)
        outer = card.body  # type: ignore[attr-defined]

        banner = tk.Frame(outer, bg=p["rose_soft"], bd=1, relief="solid", padx=12, pady=10)
        banner.pack(fill="x", pady=(0, 10))
        tk.Label(
            banner,
            text="🩺 永不闪退错误诊断面板 — 发生任何异常程序均停留于此供您排查与上报",
            bg=p["rose_soft"],
            fg=p["rose"],
            font=(FONT_FAMILY, 10, "bold"),
        ).pack(anchor="w")

        grid = tk.Frame(outer, bg=p["card_bg"])
        grid.pack(fill="x", pady=(0, 8))
        grid.columnconfigure(1, weight=1)

        ttk.Label(grid, text="错误代码 (Error Code):", style="CardBold.TLabel").grid(row=0, column=0, sticky="w", padx=(0, 10), pady=3)
        ttk.Label(grid, textvariable=self.var_err_code, style="ErrCode.TLabel").grid(row=0, column=1, sticky="w", pady=3)
        ttk.Label(grid, text="错误标题:", style="CardBold.TLabel").grid(row=1, column=0, sticky="w", padx=(0, 10), pady=3)
        ttk.Label(grid, textvariable=self.var_err_title, style="Card.TLabel").grid(row=1, column=1, sticky="w", pady=3)
        ttk.Label(grid, text="原因分析 (Cause):", style="CardBold.TLabel").grid(row=2, column=0, sticky="nw", padx=(0, 10), pady=3)
        ttk.Label(grid, textvariable=self.var_err_reason, style="Card.TLabel", wraplength=780).grid(row=2, column=1, sticky="w", pady=3)
        ttk.Label(grid, text="修复建议 (Suggested Fix):", style="CardBold.TLabel").grid(row=3, column=0, sticky="nw", padx=(0, 10), pady=3)
        ttk.Label(grid, textvariable=self.var_err_suggestion, style="Card.TLabel", wraplength=780).grid(row=3, column=1, sticky="w", pady=3)

        btn_row = tk.Frame(outer, bg=p["card_bg"])
        btn_row.pack(fill="x", pady=(4, 8))
        ttk.Button(btn_row, text="上传报错至服务端", style="Primary.TButton", command=self._safe(self.upload_current_error)).pack(
            side="left", padx=(0, 8)
        )
        ttk.Button(btn_row, text="导出本地报告", style="Action.TButton", command=self._safe(self.export_current_error)).pack(
            side="left", padx=(0, 8)
        )
        ttk.Button(btn_row, text="复制诊断文本", style="Action.TButton", command=self._safe(self.copy_current_error)).pack(
            side="left", padx=(0, 8)
        )
        ttk.Button(btn_row, text="读取手机报错", style="Sky.TButton", command=self._safe(self.read_mobile_error)).pack(
            side="left", padx=(0, 8)
        )
        ttk.Label(btn_row, textvariable=self.var_upload_status, style="CardBold.TLabel").pack(side="left")

        ttk.Label(outer, text="完整堆栈追踪与诊断上下文 (Traceback & Details):", style="CardBold.TLabel").pack(anchor="w")
        self.txt_traceback = scrolledtext.ScrolledText(outer, bg="#1E1B24", fg="#FCA5A5", font=("Consolas", 9))
        self.txt_traceback.pack(fill="both", expand=True, pady=(4, 0))

    # ------------------------------------------------------------------
    # Page 5: Server Reports
    # ------------------------------------------------------------------

    def _build_reports_page(self, parent: tk.Frame) -> None:
        p = PALETTE
        card = make_card(parent, padx=16, pady=14)
        card.pack(fill="both", expand=True)
        outer = card.body  # type: ignore[attr-defined]

        bar = tk.Frame(outer, bg=p["card_bg"])
        bar.pack(fill="x", pady=(0, 8))
        ttk.Label(bar, text="报错服务端地址:", style="CardBold.TLabel").pack(side="left", padx=(0, 6))
        ttk.Entry(bar, textvariable=self.var_crash_url, width=34).pack(side="left", padx=(0, 8))
        ttk.Button(bar, text="刷新列表", style="Sky.TButton", command=self._safe(self.refresh_server_reports)).pack(
            side="left", padx=(0, 6)
        )
        ttk.Button(bar, text="启动/停止本地服务端", style="Action.TButton", command=self._safe(self.toggle_crash_server)).pack(
            side="left"
        )

        cols = ("report_id", "timestamp", "error_code", "title")
        self.tree_reports = ttk.Treeview(outer, columns=cols, show="headings", height=10)
        self.tree_reports.heading("report_id", text="Report ID")
        self.tree_reports.heading("timestamp", text="时间")
        self.tree_reports.heading("error_code", text="错误码")
        self.tree_reports.heading("title", text="摘要 / 标题")
        self.tree_reports.column("report_id", width=150)
        self.tree_reports.column("timestamp", width=190)
        self.tree_reports.column("error_code", width=100)
        self.tree_reports.column("title", width=420)
        self.tree_reports.pack(fill="both", expand=True, pady=(0, 8))
        self.tree_reports.bind("<<TreeviewSelect>>", self._safe(self._on_report_selected))

        self._cached_reports: List[Dict[str, Any]] = []
        self.txt_report_detail = scrolledtext.ScrolledText(outer, height=10, font=("Consolas", 9))
        self.txt_report_detail.pack(fill="both", expand=True)

    # ------------------------------------------------------------------
    # Smart Recommendation Synchronization (Simple <-> Advanced)
    # ------------------------------------------------------------------

    def _rebuild_simple_device_choices(self) -> None:
        """Populate Simple Mode device selector: live ADB devices first, then curated phone presets."""
        entries: List[tuple[str, Any]] = []
        labels: List[str] = []

        for dev in self.devices:
            entries.append(("adb", dev))
            labels.append(f"【ADB 实时新推荐】{dev.model} · Android {dev.android_version} ({','.join(dev.abis or ['arm64-v8a'])})")

        for preset in DEVICE_PRESETS:
            entries.append(("preset", preset.preset_id))
            labels.append(preset.label)

        self._simple_device_entries = entries
        self.cmb_simple_target["values"] = labels
        if labels:
            self.cmb_simple_target.current(0)

    def _get_active_simple_device(self) -> tuple[Optional[DeviceSummary], str]:
        idx = self.cmb_simple_target.current()
        if 0 <= idx < len(self._simple_device_entries):
            kind, val = self._simple_device_entries[idx]
            if kind == "adb":
                return val, "auto_mobile"
            return None, str(val)
        return (self.devices[0] if self.devices else None), "auto_mobile"

    def _on_simple_target_changed(self, _event: Any = None) -> None:
        self._refresh_smart_plan()

    def _on_simple_format_changed(self, _event: Any = None) -> None:
        index = self.cmb_simple_format.current()
        if index >= 0:
            self.var_output_mode.set(self._simple_format_keys[index])
            self._on_mode_changed()

    def _refresh_smart_plan(self, *, sync_device: bool = True) -> None:
        """Recompute SmartPlan and sync both Simple Mode cards & underlying Tk variables."""
        dev, preset_id = self._get_active_simple_device()
        plan = compute_smart_plan(
            self.current_analysis,
            connected_device=dev,
            preset_id=preset_id,
            user_format_override=self.simple_format_override,
        )
        self.current_plan = plan
        p = PALETTE

        if sync_device:
            for abi, var in self.var_abis.items():
                var.set(abi in plan.abis)
            self.var_orientation.set(plan.orientation)
            self.var_control_preset.set(plan.control_preset)
            self.var_lossless.set(plan.lossless_quality)
        self.var_output_mode.set(plan.selected_mode)

        # Update Device badge & description
        self.var_simple_device_badge.set(plan.device_source_badge)
        self.var_simple_device_desc.set(plan.device_summary_text)
        if dev is not None:
            self.lbl_simple_dev_badge.configure(bg=p["mint_soft"], fg=p["mint"])
        else:
            self.lbl_simple_dev_badge.configure(bg=p["blue_soft"], fg=p["blue"])

        # Rebuild Stability & Compatibility Badges
        for w in self.frame_stability_badges.winfo_children():
            w.destroy()
        badge_styles = [
            (p["violet_soft"], p["violet"]),
            (p["blue_soft"], p["blue"]),
            (p["mint_soft"], p["mint"]),
            (p["pink_soft"], p["pink"]),
            (p["amber_soft"], p["amber"]),
        ]
        for idx, text in enumerate(plan.stability_badges):
            bg_c, fg_c = badge_styles[idx % len(badge_styles)]
            make_badge(self.frame_stability_badges, text, bg=bg_c, fg=fg_c).pack(side="left", padx=(0, 6))

        self._simple_format_keys = [key for key, _ in plan.quick_formats]
        options = []
        for key, label in plan.quick_formats:
            if self.current_analysis and key not in plan.available_modes:
                label += "（当前源未接入）"
            elif key == plan.auto_mode:
                label += "（推荐）"
            options.append(label)
        self.cmb_simple_format.configure(values=options)
        if plan.selected_mode in self._simple_format_keys:
            self.cmb_simple_format.current(self._simple_format_keys.index(plan.selected_mode))
        else:
            self.cmb_simple_format.set("请选择输出格式")

        # Update Reason Text Box
        reason_lines = plan.reason_lines
        button_text = plan.action_button_text
        if self.current_analysis and plan.selected_mode == "auto" and plan.available_modes:
            reason_lines = ["请选择输出格式。", *reason_lines]
            button_text = "请先选择输出格式"
        self.txt_simple_reason.configure(state="normal")
        self.txt_simple_reason.delete("1.0", "end")
        self.txt_simple_reason.insert("1.0", "\n".join(f"• {line}" for line in reason_lines))
        self.txt_simple_reason.configure(state="disabled")

        self.btn_simple_build.configure(
            text=button_text,
            state=self._simple_build_state(),
        )

    def _simple_build_state(self) -> str:
        plan = self.current_plan
        if not self.busy and plan and plan.selected_mode in plan.available_modes:
            return "normal"
        return "disabled"

    # ------------------------------------------------------------------
    # Never-Crash Global Exception Handling
    # ------------------------------------------------------------------

    def _install_global_exception_hooks(self) -> None:
        self.root.report_callback_exception = self._tk_exception_hook
        sys.excepthook = self._sys_exception_hook
        if hasattr(threading, "excepthook"):
            threading.excepthook = self._thread_exception_hook

    def _tk_exception_hook(self, exc_type: Any, exc_value: BaseException, exc_tb: Any) -> None:
        self.handle_exception(exc_value, context={"origin": "tk_callback"})

    def _sys_exception_hook(self, exc_type: Any, exc_value: BaseException, exc_tb: Any) -> None:
        self.handle_exception(exc_value, context={"origin": "sys_excepthook"})

    def _thread_exception_hook(self, args: Any) -> None:
        self.handle_exception(args.exc_value, context={"origin": f"thread:{getattr(args, 'thread', '')}"})

    def _safe(self, fn: Callable[..., Any]) -> Callable[..., Any]:
        """Wrap any UI event callback so it can never crash the GUI."""
        def wrapper(*args: Any, **kwargs: Any) -> Any:
            try:
                return fn(*args, **kwargs)
            except BaseException as exc:
                self.handle_exception(exc, context={"action": getattr(fn, "__name__", "callback")})
                return None
        return wrapper

    def handle_exception(self, exc: BaseException, context: Optional[Dict[str, Any]] = None) -> None:
        diag = classify_exception(exc)
        if context:
            diag.details.update(context)

        def _show() -> None:
            self._set_busy(False)
            self.show_error_diagnostic(diag)

        try:
            self.root.after(0, _show)
        except Exception:
            pass

    def show_error_diagnostic(self, diag: ErrorDiagnostic) -> None:
        self.current_diagnostic = diag
        self.var_err_code.set(diag.code)
        self.var_err_title.set(diag.title)
        self.var_err_reason.set(diag.reason)
        self.var_err_suggestion.set(diag.suggestion)
        self.var_upload_status.set("")

        self.txt_traceback.delete("1.0", "end")
        detail_json = json.dumps(diag.details, ensure_ascii=False, indent=2) if diag.details else "{}"
        self.txt_traceback.insert("1.0", f"=== Context Details ===\n{detail_json}\n\n=== Traceback ===\n{diag.traceback_text}")

        self.append_log(f"[{diag.code}] {diag.title}: {diag.reason}", "error")
        self.var_status.set(f"发生错误 [{diag.code}] — 已切换至错误诊断中心（程序未退出）")
        self.switch_page("error")

    # ------------------------------------------------------------------
    # Logging & Background Worker Helper
    # ------------------------------------------------------------------

    def append_log(self, msg: str, level: str = "info") -> None:
        ts = datetime.now().strftime("%H:%M:%S")
        line = f"[{ts}] {msg}"
        self.log_history.append(line)
        if len(self.log_history) > 1000:
            self.log_history = self.log_history[-800:]

        def _write() -> None:
            self.txt_log.insert("end", line + "\n", level)
            self.txt_log.see("end")

        try:
            self.root.after(0, _write)
        except Exception:
            pass

    def _set_busy(self, busy: bool, status_text: Optional[str] = None) -> None:
        self.busy = busy
        state = "disabled" if busy else "normal"
        for btn in (self.btn_build, self.btn_deploy, self.btn_simple_build, self.btn_simple_deploy):
            try:
                btn.configure(state=self._simple_build_state() if btn is self.btn_simple_build else state)
            except Exception:
                pass
        if status_text is not None:
            self.var_status.set(status_text)

    def _set_progress(self, pct: int, text: str) -> None:
        def _upd() -> None:
            self.progress["value"] = max(0, min(100, pct))
            self.var_status.set(text)
        try:
            self.root.after(0, _upd)
        except Exception:
            pass

    def _run_in_worker(
        self,
        label: str,
        fn: Callable[[], Any],
        on_success: Callable[[Any], None],
    ) -> None:
        if self.busy:
            messagebox.showinfo("任务进行中", "当前已有后台任务正在执行，请等待完成后再试。")
            return
        self._set_busy(True, f"正在执行: {label}...")

        def _worker() -> None:
            try:
                res = fn()
                self.root.after(0, lambda: self._finish_worker(res, on_success))
            except BaseException as exc:
                self.handle_exception(exc, context={"task": label})

        threading.Thread(target=_worker, daemon=True, name=f"worker-{label}").start()

    def _finish_worker(self, res: Any, on_success: Callable[[Any], None]) -> None:
        try:
            self._set_busy(False)
            on_success(res)
        except BaseException as exc:
            self.handle_exception(exc, context={"phase": "on_success"})

    # ------------------------------------------------------------------
    # Game Import & Analysis
    # ------------------------------------------------------------------

    def browse_game_dir(self) -> None:
        init_dir = self.var_game_dir.get().strip() or DEFAULT_BROWSE_DIR
        if not os.path.isdir(init_dir):
            init_dir = os.path.expanduser("~")
        chosen = filedialog.askdirectory(parent=self.root, title="选择游戏目录", initialdir=init_dir)
        if chosen:
            self.var_game_dir.set(chosen)
            self.start_analysis()

    def browse_game_file(self) -> None:
        chosen = filedialog.askopenfilename(
            parent=self.root,
            title="选择游戏目录内的主程序、归档或脚本",
            initialdir=self.var_game_dir.get().strip() or DEFAULT_BROWSE_DIR,
        )
        if chosen:
            self.var_game_dir.set(resolve_game_directory(chosen))
            self.start_analysis()

    def start_analysis(self) -> None:
        if self.busy:
            self.var_status.set("当前任务尚未完成，请稍后再识别游戏。")
            return
        game_dir = self.var_game_dir.get().strip().strip('"')
        if not game_dir:
            messagebox.showwarning("请选择目录", "请先选择一个游戏目录。")
            return
        self.current_analysis = None
        self.var_engine.set("正在识别")
        self.var_size.set("-")
        self.var_encryption.set("-")
        self.var_encodings.set("-")
        self._refresh_smart_plan(sync_device=False)
        self.append_log(f"开始分析游戏目录: {game_dir}", "info")
        self._run_in_worker(
            "分析游戏",
            lambda: analyze_game(game_dir, progress_cb=self._set_progress),
            self._apply_analysis_result,
        )

    def _apply_analysis_result(self, res: AnalysisResult) -> None:
        self.current_analysis = res
        info = res.game_info
        self.var_game_dir.set(info.root_dir)

        self.var_engine.set(info.engine)
        self.var_size.set(_format_size(info.total_size))
        self.var_encryption.set(res.encryption_summary)

        if res.detected_encodings:
            enc_str = ", ".join(f"{k} ({v})" for k, v in list(res.detected_encodings.items())[:3])
        else:
            enc_str = res.primary_encoding
        self.var_encodings.set(enc_str)

        font_names = [os.path.basename(f) for f in info.fonts]
        self.var_fonts.set(", ".join(font_names[:6]) + (" ..." if len(font_names) > 6 else "") if font_names else "无内置字体")

        # Update Advanced warnings box
        self.txt_warnings.configure(state="normal")
        self.txt_warnings.delete("1.0", "end")
        if res.all_warnings:
            self.txt_warnings.insert("1.0", "\n".join(f"• {w}" for w in res.all_warnings))
        else:
            self.txt_warnings.insert("1.0", "✓ 未发现明显兼容性风险，可直接开始无损移植。")
        self.txt_warnings.configure(state="disabled")

        # Populate shared editable fields
        self.var_app_name.set(info.name)
        self.var_package_id.set(res.suggested_package)
        if info.fonts and not self.var_custom_font.get().strip():
            self.var_custom_font.set(info.fonts[0])

        # Refresh compatibility and device settings while keeping the chosen format.
        self._refresh_smart_plan()
        self._update_default_output_path()

        plan_mode = self.current_plan.auto_mode if self.current_plan else res.recommended_mode
        self.append_log(
            f"识别完成: {info.name} | 引擎={info.engine} | 体积={_format_size(info.total_size)} | 智能推荐={plan_mode.upper()}",
            "success",
        )
        selected = self.var_output_mode.get()
        target_status = f"已选 {MODE_LABELS[selected]}" if selected in MODE_LABELS else "请选择输出格式"
        self.var_status.set(f"识别完成: {info.name} ({info.engine}) · {target_status}")

    def _on_mode_changed(self) -> None:
        self.simple_format_override = self.var_output_mode.get()
        self._refresh_smart_plan(sync_device=False)
        self._update_default_output_path()

    def _update_default_output_path(self) -> None:
        name = self.var_app_name.get().strip() or (self.current_analysis.game_info.name if self.current_analysis else "")
        if not name:
            return
        mode = self.var_output_mode.get()
        if mode == "auto" and self.current_analysis:
            mode = self.current_plan.auto_mode if self.current_plan else self.current_analysis.recommended_mode
        self.var_output_path.set(default_output_path(name, mode) if mode in OUTPUT_SUFFIXES else "")

    # ------------------------------------------------------------------
    # ADB Device Probe
    # ------------------------------------------------------------------

    def start_device_probe(self) -> None:
        self.append_log("正在通过 ADB 检测已连接的手机设备...", "info")
        self._run_in_worker("检测手机配置", probe_connected_devices, self._apply_device_list)

    def _apply_device_list(self, devices: List[DeviceSummary]) -> None:
        self.devices = devices
        self._rebuild_simple_device_choices()
        p = PALETTE

        if not devices:
            self.cmb_devices["values"] = []
            self.var_device_choice.set("未检测到在线 ADB 设备")
            self.var_device_detail.set("未发现已授权的 Android 设备。请连接 USB 或执行 `adb connect` 后重试，或直接在简易模式选择手机型号预设。")
            self.var_adb_sidebar_badge.set("⚪ 未连 ADB 真机")
            self.lbl_adb_mini.configure(fg=p["muted"])
            self._refresh_smart_plan()
            self.append_log("未检测到在线 ADB 设备（已使用手机型号预设）。", "warn")
            self.var_status.set("未检测到手机设备（可选择型号预设或手动配置）")
            return

        labels = [d.display_label for d in devices]
        self.cmb_devices["values"] = labels
        self.cmb_devices.current(0)
        self._apply_device_recommendation(devices[0])
        self.var_adb_sidebar_badge.set(f"🟢 {devices[0].model}")
        self.lbl_adb_mini.configure(fg=p["mint"])
        self._refresh_smart_plan()
        self.append_log(f"检测到 {len(devices)} 台设备，已切换为 ADB 实时新推荐。", "success")

    def _on_device_selected(self, _event: Any = None) -> None:
        idx = self.cmb_devices.current()
        if 0 <= idx < len(self.devices):
            self._apply_device_recommendation(self.devices[idx])

    def _apply_device_recommendation(self, dev: DeviceSummary) -> None:
        for abi, selected in self.var_abis.items():
            selected.set(abi in dev.recommended_abis)
        self.var_orientation.set(dev.recommended_orientation)

        ram_str = f"{dev.ram_mb / 1024:.1f} GB" if dev.ram_mb > 0 else "Unknown"
        notes_str = " | ".join(dev.recommended_notes) if dev.recommended_notes else "已按设备参数自动推荐"
        self.var_device_detail.set(
            f"机型: {dev.model}  |  Android {dev.android_version} (API {dev.api_level})  |  "
            f"ABI: {', '.join(dev.abis)}  |  分辨率: {dev.resolution}  |  内存: {ram_str}\n"
            f"推荐说明: {notes_str}"
        )
        self.var_status.set(f"已连接设备: {dev.model}（已应用 ADB 实时新推荐）")

    def _get_selected_device_serial(self) -> str:
        dev, _ = self._get_active_simple_device()
        if dev is not None:
            return dev.serial
        idx = self.cmb_devices.current()
        if 0 <= idx < len(self.devices):
            return self.devices[idx].serial
        return ""

    # ------------------------------------------------------------------
    # File Browsers for Overrides
    # ------------------------------------------------------------------

    def browse_icon(self) -> None:
        path = filedialog.askopenfilename(
            title="选择自定义应用图标",
            filetypes=[("Image Files", "*.png *.jpg *.jpeg *.ico *.bmp"), ("All Files", "*.*")],
        )
        if path:
            self.var_icon_path.set(path)

    def browse_font(self) -> None:
        path = filedialog.askopenfilename(
            title="选择自定义字体文件",
            filetypes=[("Font Files", "*.ttf *.otf *.ttc"), ("All Files", "*.*")],
        )
        if path:
            self.var_custom_font.set(path)

    def browse_output(self) -> None:
        path = filedialog.asksaveasfilename(
            title="选择输出 APK", defaultextension=".apk", initialdir=DEFAULT_OUTPUT_DIR,
            filetypes=[("Hiraku APK", "*.apk")],
        )
        if path:
            self.var_output_path.set(path)

    # ------------------------------------------------------------------
    # Conversion & One-Click ADB Deploy
    # ------------------------------------------------------------------

    def _collect_config(self, output_mode: Optional[str] = None) -> ConversionConfig:
        abis = [abi for abi, selected in self.var_abis.items() if selected.get()] or ["arm64-v8a"]
        return ConversionConfig(
            game_dir=self.var_game_dir.get().strip(),
            output_mode=output_mode if output_mode is not None else self.var_output_mode.get(),
            output_path=self.var_output_path.get().strip(),
            app_name=self.var_app_name.get().strip(),
            package_name=self.var_package_id.get().strip(),
            icon_path=self.var_icon_path.get().strip(),
            abis=abis,
            orientation=self.var_orientation.get(),
            custom_font=self.var_custom_font.get().strip(),
            control_preset=self.var_control_preset.get(),
            script_encoding="" if self.var_script_encoding.get() == "自动" else self.var_script_encoding.get(),
            lossless_quality=self.var_lossless.get(),
            crash_server_url=self.var_crash_url.get().strip() or DEFAULT_CRASH_SERVER_URL,
            template_apk=DEFAULT_TEMPLATE,
            device_serial=self._get_selected_device_serial(),
        )

    def _start_simple_conversion(self) -> None:
        plan = self.current_plan
        if plan and self._simple_build_state() == "normal":
            self.start_conversion(output_mode=plan.selected_mode)

    def start_conversion(self, *, output_mode: Optional[str] = None) -> None:
        cfg = self._collect_config(output_mode)
        if not cfg.game_dir:
            messagebox.showwarning("未选择游戏目录", "请先导入一个游戏目录。")
            return
        self.switch_page("log")
        self._run_in_worker(
            "转换构建",
            lambda: run_conversion(cfg, progress_cb=self._set_progress, log_cb=self.append_log),
            self._on_conversion_done,
        )

    def _on_conversion_done(self, res: ConversionResult) -> None:
        self.last_conversion = res
        self.var_output_path.set(res.output_path)
        self.var_package_id.set(res.package_name)
        notes = "\n".join(f"• {n}" for n in res.notes)
        self.var_status.set(f"转换完成: {res.output_path} ({_format_size(res.size_bytes)})")
        messagebox.showinfo(
            "✨ 转换完成",
            f"模式: {MODE_LABELS.get(res.mode, res.mode)}\n"
            f"输出路径: {res.output_path}\n"
            f"体积: {_format_size(res.size_bytes)}\n\n{notes}",
        )

    def start_adb_deploy(self) -> None:
        apk_path = ""
        external_dir = ""
        pkg = self.var_package_id.get().strip()
        if (
            self.last_conversion
            and self.last_conversion.mode in ("apk", "external_apk")
            and os.path.isfile(self.last_conversion.output_path)
            and self.var_output_path.get().strip() == self.last_conversion.output_path
        ):
            apk_path = self.last_conversion.output_path
            pkg = self.last_conversion.package_name
            external_dir = self.last_conversion.external_game_dir
        elif self.var_output_path.get().strip().lower().endswith(".apk") and os.path.isfile(self.var_output_path.get().strip()):
            apk_path = self.var_output_path.get().strip()
        else:
            apk_path = filedialog.askopenfilename(
                title="选择要部署的 APK 文件",
                initialdir=DEFAULT_OUTPUT_DIR,
                filetypes=[("Android APK", "*.apk")],
            )
            if not apk_path:
                return

        if not pkg:
            messagebox.showwarning("缺少包名", "请先导入游戏或在高级模式填写正确的 Package ID 后再部署。")
            return

        if external_dir or self.var_output_mode.get() == "external_apk":
            external_dir = filedialog.askdirectory(
                title="选择要推送的外置 XP3 目录",
                initialdir=external_dir or self.var_game_dir.get().strip() or DEFAULT_BROWSE_DIR,
                mustexist=True,
            )
            if not external_dir:
                return

        serial = self._get_selected_device_serial() or None
        self.switch_page("log")
        self._run_in_worker(
            "ADB 一键部署",
            lambda: deploy_apk_to_device(
                apk_path, pkg, device_serial=serial, log_cb=self.append_log, external_game_dir=external_dir
            ),
            self._on_deploy_done,
        )

    def _on_deploy_done(self, res: DeployResult) -> None:
        if res.crash_detected:
            self._show_mobile_error(res.package_name, res.crash_report or {}, res.log_tail)
        else:
            self.var_status.set(f"已成功部署并启动于设备 {res.device_serial}")
            messagebox.showinfo(
                "✨ 部署成功",
                f"已安装并启动 {res.package_name}\n目标设备: {res.device_serial}\n启动监听无崩溃日志。",
            )

    def _show_mobile_error(self, package: str, report: Dict[str, Any], log: str = "") -> None:
        self.show_error_diagnostic(ErrorDiagnostic(
            code=str(report.get("error_code") or "E5100"),
            title="移动端运行异常",
            reason=str(report.get("message") or f"运行 {package} 时捕获到异常日志。"),
            suggestion="可导出诊断报告或选择上传至报错服务端。",
            traceback_text=str(report.get("trace") or log),
            details={"package": package, "mobile_crash_report": report},
        ))

    def read_mobile_error(self) -> None:
        package = self.var_package_id.get().strip()
        serial = self._get_selected_device_serial()

        def finish(report: Optional[Dict[str, Any]]) -> None:
            if report:
                self._show_mobile_error(package, report)
            else:
                self.var_status.set("目标应用当前进程中没有可读取的结构化报错。")

        self._run_in_worker("读取手机报错", lambda: collect_android_report(package, serial), finish)

    def open_output_folder(self) -> None:
        target = self.var_output_path.get().strip() or DEFAULT_OUTPUT_DIR
        folder = target if os.path.isdir(target) else os.path.dirname(os.path.abspath(target))
        os.makedirs(folder, exist_ok=True)
        if sys.platform == "win32":
            os.startfile(folder)
        else:
            subprocess.Popen(["xdg-open", folder])

    # ------------------------------------------------------------------
    # Crash Report Server & Error Upload/Export
    # ------------------------------------------------------------------

    def toggle_crash_server(self) -> None:
        if self.crash_server.is_running:
            self.crash_server.stop()
            self.var_server_status.set("报错服务: 未启动")
            self.btn_server_toggle.configure(text="启动报错服务端")
            self.append_log("本地报错服务端已停止。", "info")
            return

        url = self.var_crash_url.get().strip() or DEFAULT_CRASH_SERVER_URL
        parsed = urllib.parse.urlparse(url)
        host = parsed.hostname or "127.0.0.1"
        port = parsed.port or 18765
        started_url = self.crash_server.start(host=host, port=port)
        self.var_crash_url.set(started_url)
        self.var_server_status.set("报错服务: 运行中")
        self.btn_server_toggle.configure(text="停止报错服务端")
        self.append_log(f"本地报错服务端已启动: {started_url}", "success")

    def open_reports_tab(self) -> None:
        self.switch_page("reports")

    def refresh_server_reports(self) -> None:
        url = self.var_crash_url.get().strip() or DEFAULT_CRASH_SERVER_URL
        try:
            reports = CrashServerController.fetch_reports(url)
        except Exception as exc:
            self.append_log(f"获取报错列表失败 ({url}): {exc}", "warn")
            return

        self._cached_reports = reports
        for iid in self.tree_reports.get_children():
            self.tree_reports.delete(iid)
        for idx, item in enumerate(reports):
            rid = item.get("report_id") or item.get("id") or str(idx + 1)
            ts = item.get("timestamp") or item.get("received_at") or "-"
            code = item.get("error_code") or item.get("code") or "-"
            title = item.get("title") or item.get("reason") or item.get("message") or "-"
            self.tree_reports.insert("", "end", iid=str(idx), values=(rid, ts, code, title))

    def _on_report_selected(self, _event: Any = None) -> None:
        sel = self.tree_reports.selection()
        if not sel:
            return
        idx = int(sel[0])
        if 0 <= idx < len(self._cached_reports):
            self.txt_report_detail.delete("1.0", "end")
            self.txt_report_detail.insert("1.0", json.dumps(self._cached_reports[idx], ensure_ascii=False, indent=2))

    def _build_current_report_payload(self) -> Dict[str, Any]:
        diag = self.current_diagnostic or ErrorDiagnostic(
            code="E0000",
            title="手动诊断快照",
            reason="用户主动触发诊断报告导出/上传",
            suggestion="无",
        )
        ctx = {
            "game_dir": self.var_game_dir.get(),
            "output_mode": self.var_output_mode.get(),
            "package_id": self.var_package_id.get(),
            "orientation": self.var_orientation.get(),
            "control_preset": self.var_control_preset.get(),
        }
        log_tail = "\n".join(self.log_history[-80:])
        return diag.to_report_dict(context=ctx, log_tail=log_tail)

    def upload_current_error(self) -> None:
        url = self.var_crash_url.get().strip() or DEFAULT_CRASH_SERVER_URL
        payload = self._build_current_report_payload()
        ok, msg, _rid = upload_diagnostic_report(url, payload)
        self.var_upload_status.set(msg)
        self.append_log(f"报错上报结果: {msg}", "success" if ok else "warn")
        if ok:
            self.refresh_server_reports()

    def export_current_error(self) -> None:
        default_name = f"galaapk_error_{datetime.now().strftime('%Y%m%d_%H%M%S')}.json"
        dest = filedialog.asksaveasfilename(
            title="导出本地诊断报告",
            initialfile=default_name,
            defaultextension=".json",
            filetypes=[("JSON Report", "*.json")],
        )
        if not dest:
            return
        saved = export_diagnostic_report(self._build_current_report_payload(), dest)
        self.var_upload_status.set(f"已导出: {saved}")
        self.append_log(f"诊断报告已导出至: {saved}", "success")

    def copy_current_error(self) -> None:
        text = json.dumps(self._build_current_report_payload(), ensure_ascii=False, indent=2)
        self.root.clipboard_clear()
        self.root.clipboard_append(text)
        self.var_upload_status.set("已复制诊断 JSON 到剪贴板")

    def clear_logs(self) -> None:
        self.txt_log.delete("1.0", "end")
        self.log_history.clear()

    def save_logs(self) -> None:
        dest = filedialog.asksaveasfilename(
            title="导出运行日志",
            initialfile=f"galaapk_log_{datetime.now().strftime('%Y%m%d_%H%M%S')}.log",
            defaultextension=".log",
            filetypes=[("Log Files", "*.log *.txt")],
        )
        if dest:
            with open(dest, "w", encoding="utf-8") as f:
                f.write("\n".join(self.log_history))
            self.append_log(f"日志已保存至: {dest}", "success")

    def _on_close(self) -> None:
        try:
            if self.crash_server.is_running:
                self.crash_server.stop()
        except Exception:
            pass
        self.root.destroy()


def create_app(root: Optional[tk.Tk] = None) -> tuple[tk.Tk, GalaapkApp]:
    """Instantiate Tk root and GalaapkApp (also used by automated smoke tests)."""
    _enable_windows_dpi_awareness()
    tk_root = root if root is not None else tk.Tk()
    app = GalaapkApp(tk_root)
    return tk_root, app


def main(argv: Optional[List[str]] = None) -> int:
    args = list(sys.argv[1:] if argv is None else argv)
    if "--help" in args or "-h" in args:
        print("Galaapk Desktop GUI\nUsage: Galaapk.exe [--smoke-test]")
        return 0
    if "--smoke-test" in args:
        from pathlib import Path
        from tempfile import TemporaryDirectory
        from zipfile import ZipFile

        from galaapk.hiraku_apk import NATIVE_LIBRARY

        if not os.path.isfile(DEFAULT_TEMPLATE):
            return 2
        root, app = create_app()
        try:
            root.withdraw()
            root.update_idletasks()
            if not app.cmb_simple_format["values"]:
                return 3
            with TemporaryDirectory(prefix="gala-desktop-smoke-") as folder:
                work = Path(folder)
                source = work / "source"
                source.mkdir()
                text = "Galaapk desktop conversion smoke test."
                (source / "0.txt").write_text(
                    "*define\ngame\n*start\n" + chr(96) + text + "@\nend\n",
                    encoding="ascii",
                )
                app.var_game_dir.set(str(source))
                app.var_output_path.set(str(work / "smoke.apk"))
                app.var_package_id.set("org.galaapk.desktop.smoke")
                result = run_conversion(app._collect_config())
                with ZipFile(result.output_path) as apk:
                    if NATIVE_LIBRARY not in apk.namelist() or text.encode() not in apk.read("assets/main.hdp"):
                        return 4
        finally:
            app._on_close()
        print("Galaapk native desktop smoke-test: OK")
        return 0

    root, _app = create_app()
    root.mainloop()
    return 0


if __name__ == "__main__":
    sys.exit(main())
