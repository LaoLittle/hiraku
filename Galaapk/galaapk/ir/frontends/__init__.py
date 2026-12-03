"""IR frontends for parsing visual novel engine scripts into Unified IR."""
from .kag_frontend import (
    parse_kag,
    parse_kag_directory,
    parse_kag_script,
    parse_kag_texts,
    parse_kag_xp3,
)
from .nscripter_frontend import (
    decode_nscript_dat,
    parse_nscripter,
    parse_nscripter_file,
    parse_nscripter_text,
)
from .softpal_frontend import parse_softpal

__all__ = [
    "parse_kag",
    "parse_kag_directory",
    "parse_kag_script",
    "parse_kag_texts",
    "parse_kag_xp3",
    "decode_nscript_dat",
    "parse_nscripter",
    "parse_nscripter_file",
    "parse_nscripter_text",
    "parse_softpal",
]
