"""Unified IR, cross-engine transpilers, and local-LLM AI rule engine."""
from .ai_rule_engine import (
    CustomRule,
    DEFAULT_RULES_PATH,
    RuleLibrary,
    analyze_unknown_ops_with_llm,
    apply_rules_to_project,
    make_rule_key,
)
from .backends import emit_krkr_project, emit_renpy_project
from .frontends import (
    decode_nscript_dat,
    parse_kag,
    parse_kag_directory,
    parse_kag_script,
    parse_kag_texts,
    parse_kag_xp3,
    parse_nscripter,
    parse_nscripter_file,
    parse_nscripter_text,
)
from .schema import IROp, IRProject, IRScene, Opcode, STANDARD_OPCODES, normalize_opcode

__all__ = [
    "Opcode",
    "STANDARD_OPCODES",
    "normalize_opcode",
    "IROp",
    "IRScene",
    "IRProject",
    "parse_kag",
    "parse_kag_directory",
    "parse_kag_script",
    "parse_kag_texts",
    "parse_kag_xp3",
    "decode_nscript_dat",
    "parse_nscripter",
    "parse_nscripter_file",
    "parse_nscripter_text",
    "emit_renpy_project",
    "emit_krkr_project",
    "CustomRule",
    "DEFAULT_RULES_PATH",
    "RuleLibrary",
    "make_rule_key",
    "apply_rules_to_project",
    "analyze_unknown_ops_with_llm",
]
