"""IR backends for emitting target visual novel engine projects."""
from .krkr_backend import emit_krkr_project
from .renpy_backend import emit_renpy_project

__all__ = [
    "emit_renpy_project",
    "emit_krkr_project",
]
