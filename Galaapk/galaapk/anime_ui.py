"""Modern Anime UI styling & Pillow visual helpers for Galaapk.

Inspired by modern Chinese anime-styled pan-parser desktop clients
(soft sakura-pink + sky-blue pastel cards, clean typography, rounded
badges, and a circular anime mascot avatar).
"""
from __future__ import annotations

import os
import sys
from pathlib import Path
from typing import Optional, Tuple

import tkinter as tk
from tkinter import ttk

try:
    from PIL import Image, ImageDraw, ImageTk
    HAS_PIL = True
except Exception:
    HAS_PIL = False


# ---------------------------------------------------------------------------
# Sakura Sky Anime Palette
# ---------------------------------------------------------------------------
PALETTE = {
    "bg": "#F5F6FC",            # Main pastel lavender-white backdrop
    "sidebar_bg": "#FFFFFF",    # Pure white left navigation rail
    "card_bg": "#FFFFFF",       # Elevated card surface
    "card_border": "#E7E4F6",   # Soft lavender hairline border
    "input_bg": "#F9FAFE",      # Soft input background
    "text": "#23253A",          # Deep ink navy-slate
    "muted": "#6E7391",         # Soft muted indigo-gray
    "pink": "#FF6B9E",          # Primary Sakura Pink
    "pink_hover": "#FF4F8B",    # Primary hover
    "pink_soft": "#FFF0F6",     # Soft sakura tint
    "pink_border": "#FFC6DC",   # Soft sakura border
    "blue": "#5A8BFF",          # Quark/Sky Blue secondary accent
    "blue_hover": "#4073F4",    # Sky Blue hover
    "blue_soft": "#EEF4FF",     # Soft sky tint
    "blue_border": "#C7DBFF",   # Soft sky border
    "violet": "#7C5CFF",        # Stability violet accent
    "violet_soft": "#F3F0FF",   # Soft violet tint
    "mint": "#10B981",          # Success mint
    "mint_soft": "#ECFDF5",     # Soft mint tint
    "amber": "#D97706",         # Warning amber
    "amber_soft": "#FFFBEB",    # Soft amber tint
    "rose": "#E11D48",          # Error rose
    "rose_soft": "#FFF1F2",     # Soft rose tint
    "log_bg": "#161826",        # Deep night-sky log terminal
    "log_fg": "#E6EAFF",
}

FONT_FAMILY = "Microsoft YaHei UI"


def resolve_asset_path(rel_path: str) -> Path:
    """Locate bundled UI assets both in source checkout and PyInstaller exe."""
    if getattr(sys, "frozen", False) and hasattr(sys, "_MEIPASS"):
        meipass = Path(getattr(sys, "_MEIPASS")) / rel_path
        if meipass.exists():
            return meipass
        exe_local = Path(sys.executable).resolve().parent / rel_path
        if exe_local.exists():
            return exe_local
    return Path(__file__).resolve().parent.parent / rel_path


def make_gradient_banner(
    width: int,
    height: int,
    color_left: Tuple[int, int, int] = (255, 118, 168),
    color_right: Tuple[int, int, int] = (106, 148, 255),
    radius: int = 16,
) -> Optional["ImageTk.PhotoImage"]:
    """Render an anti-aliased horizontal pastel anime gradient card with subtle sparkles."""
    if not HAS_PIL or width <= 4 or height <= 4:
        return None
    img = Image.new("RGBA", (width, height), (0, 0, 0, 0))
    grad = Image.new("RGBA", (width, height), (0, 0, 0, 255))
    px = grad.load()
    for x in range(width):
        t = x / max(1, width - 1)
        r = int(color_left[0] + (color_right[0] - color_left[0]) * t)
        g = int(color_left[1] + (color_right[1] - color_left[1]) * t)
        b = int(color_left[2] + (color_right[2] - color_left[2]) * t)
        for y in range(height):
            # Subtle vertical lightening
            yv = int(10 * (1.0 - y / max(1, height - 1)))
            px[x, y] = (min(255, r + yv), min(255, g + yv), min(255, b + yv), 255)

    # Decorative translucent sakura bubbles / glow orbs
    overlay = Image.new("RGBA", (width, height), (0, 0, 0, 0))
    od = ImageDraw.Draw(overlay)
    od.ellipse((width - 170, -45, width + 30, 155), fill=(255, 255, 255, 36))
    od.ellipse((width - 260, 35, width - 110, 185), fill=(255, 255, 255, 24))
    od.ellipse((-30, height - 70, 110, height + 70), fill=(255, 255, 255, 28))
    grad = Image.alpha_composite(grad, overlay)

    mask = Image.new("L", (width, height), 0)
    md = ImageDraw.Draw(mask)
    md.rounded_rectangle((0, 0, width - 1, height - 1), radius=radius, fill=255)
    img.paste(grad, (0, 0), mask)
    return ImageTk.PhotoImage(img)


def load_circular_mascot(
    size: int = 84,
    ring_color: Tuple[int, int, int, int] = (255, 130, 178, 255),
) -> Optional["ImageTk.PhotoImage"]:
    """Load assets/mascot_avatar.png as a crisp anti-aliased circular badge."""
    if not HAS_PIL:
        return None
    path = resolve_asset_path("assets/mascot_avatar.png")
    scale = 3
    hi = size * scale
    canvas = Image.new("RGBA", (hi, hi), (0, 0, 0, 0))
    draw = ImageDraw.Draw(canvas)

    # Outer pastel ring
    ring_w = 4 * scale
    draw.ellipse((0, 0, hi - 1, hi - 1), fill=ring_color)
    draw.ellipse((ring_w, ring_w, hi - 1 - ring_w, hi - 1 - ring_w), fill=(255, 255, 255, 255))

    inner_pad = 6 * scale
    inner_size = hi - inner_pad * 2

    if path.is_file():
        try:
            src = Image.open(path).convert("RGBA")
            # Center square crop
            w, h = src.size
            side = min(w, h)
            left = (w - side) // 2
            top = (h - side) // 2
            src = src.crop((left, top, left + side, top + side)).resize(
                (inner_size, inner_size), Image.Resampling.LANCZOS
            )
            mask = Image.new("L", (inner_size, inner_size), 0)
            ImageDraw.Draw(mask).ellipse((0, 0, inner_size - 1, inner_size - 1), fill=255)
            canvas.paste(src, (inner_pad, inner_pad), mask)
        except Exception:
            _draw_fallback_mascot(canvas, inner_pad, inner_size)
    else:
        _draw_fallback_mascot(canvas, inner_pad, inner_size)

    final = canvas.resize((size, size), Image.Resampling.LANCZOS)
    return ImageTk.PhotoImage(final)


def _draw_fallback_mascot(canvas: "Image.Image", pad: int, size: int) -> None:
    """Cute sakura emblem fallback if mascot_avatar.png is absent."""
    d = ImageDraw.Draw(canvas)
    d.ellipse((pad, pad, pad + size, pad + size), fill=(255, 232, 242, 255))
    cx = pad + size // 2
    cy = pad + size // 2
    r = size // 5
    for dx, dy in [(0, -r), (r, -r // 3), (r * 2 // 3, r), (-r * 2 // 3, r), (-r, -r // 3)]:
        d.ellipse((cx + dx - r // 2, cy + dy - r // 2, cx + dx + r // 2, cy + dy + r // 2), fill=(255, 118, 168, 255))
    d.ellipse((cx - r // 3, cy - r // 3, cx + r // 3, cy + r // 3), fill=(255, 242, 168, 255))


def configure_anime_ttk_styles(root: tk.Tk) -> None:
    """Configure modern flat Sakura-Sky ttk styles."""
    style = ttk.Style(root)
    try:
        style.theme_use("clam")
    except tk.TclError:
        pass

    p = PALETTE
    root.configure(bg=p["bg"])

    style.configure("TFrame", background=p["bg"])
    style.configure("Card.TFrame", background=p["card_bg"])
    style.configure("Sidebar.TFrame", background=p["sidebar_bg"])
    style.configure("TLabel", background=p["bg"], foreground=p["text"], font=(FONT_FAMILY, 9))
    style.configure("Card.TLabel", background=p["card_bg"], foreground=p["text"], font=(FONT_FAMILY, 9))
    style.configure("CardMuted.TLabel", background=p["card_bg"], foreground=p["muted"], font=(FONT_FAMILY, 8))
    style.configure("CardBold.TLabel", background=p["card_bg"], foreground=p["text"], font=(FONT_FAMILY, 9, "bold"))
    style.configure("Muted.TLabel", background=p["bg"], foreground=p["muted"], font=(FONT_FAMILY, 8))
    style.configure("Bold.TLabel", background=p["bg"], foreground=p["text"], font=(FONT_FAMILY, 9, "bold"))
    style.configure("ErrCode.TLabel", background=p["rose_soft"], foreground=p["rose"], font=("Consolas", 11, "bold"))

    style.configure(
        "TLabelframe",
        background=p["card_bg"],
        bordercolor=p["card_border"],
        relief="solid",
        borderwidth=1,
    )
    style.configure(
        "TLabelframe.Label",
        background=p["card_bg"],
        foreground=p["violet"],
        font=(FONT_FAMILY, 9, "bold"),
    )

    style.configure("TEntry", fieldbackground=p["input_bg"], bordercolor=p["card_border"], padding=(6, 5))
    style.configure("TCombobox", fieldbackground=p["input_bg"], bordercolor=p["card_border"], padding=(6, 4))
    style.configure("TRadiobutton", background=p["card_bg"], foreground=p["text"], font=(FONT_FAMILY, 9))
    style.configure("TCheckbutton", background=p["card_bg"], foreground=p["text"], font=(FONT_FAMILY, 9))

    # Sakura Pink Primary Button
    style.configure(
        "Primary.TButton",
        font=(FONT_FAMILY, 10, "bold"),
        padding=(18, 9),
        borderwidth=0,
        relief="flat",
    )
    style.map(
        "Primary.TButton",
        background=[("disabled", "#F3B8CE"), ("active", p["pink_hover"]), ("!disabled", p["pink"])],
        foreground=[("!disabled", "#FFFFFF"), ("disabled", "#FFFFFF")],
    )

    # Sky Blue Action Button
    style.configure(
        "Sky.TButton",
        font=(FONT_FAMILY, 9, "bold"),
        padding=(14, 7),
        borderwidth=0,
        relief="flat",
    )
    style.map(
        "Sky.TButton",
        background=[("disabled", "#C4D6FF"), ("active", p["blue_hover"]), ("!disabled", p["blue"])],
        foreground=[("!disabled", "#FFFFFF"), ("disabled", "#FFFFFF")],
    )

    # Soft Outline Button
    style.configure(
        "Action.TButton",
        font=(FONT_FAMILY, 9),
        padding=(12, 6),
        borderwidth=1,
        relief="solid",
        bordercolor=p["card_border"],
    )
    style.map(
        "Action.TButton",
        background=[("active", p["blue_soft"]), ("!disabled", "#FFFFFF")],
        foreground=[("!disabled", p["text"])],
    )

    # Progressbar
    style.configure(
        "Anime.Horizontal.TProgressbar",
        troughcolor="#EAE8F6",
        background=p["pink"],
        bordercolor="#EAE8F6",
        lightcolor=p["pink"],
        darkcolor=p["pink"],
        thickness=8,
    )

    # Treeview
    style.configure(
        "Treeview",
        background="#FFFFFF",
        fieldbackground="#FFFFFF",
        foreground=p["text"],
        rowheight=26,
        font=(FONT_FAMILY, 9),
    )
    style.configure("Treeview.Heading", font=(FONT_FAMILY, 9, "bold"), background=p["bg"], foreground=p["text"])


def make_card(parent: tk.Widget, padx: int = 16, pady: int = 14) -> tk.Frame:
    """Create a clean modern white card with soft lavender hairline border."""
    outer = tk.Frame(
        parent,
        bg=PALETTE["card_bg"],
        highlightbackground=PALETTE["card_border"],
        highlightthickness=1,
        bd=0,
    )
    inner = tk.Frame(outer, bg=PALETTE["card_bg"])
    inner.pack(fill="both", expand=True, padx=padx, pady=pady)
    outer.body = inner  # type: ignore[attr-defined]
    return outer


def make_badge(
    parent: tk.Widget,
    text: str,
    bg: str = PALETTE["violet_soft"],
    fg: str = PALETTE["violet"],
    border: Optional[str] = None,
) -> tk.Label:
    """Create a compact colored pill badge."""
    lbl = tk.Label(
        parent,
        text=text,
        bg=bg,
        fg=fg,
        font=(FONT_FAMILY, 8, "bold"),
        padx=9,
        pady=3,
        bd=0,
    )
    if border:
        lbl.configure(highlightbackground=border, highlightthickness=1)
    return lbl
