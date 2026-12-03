r"""Local-LLM AI Rule Engine & persistent custom rule library for unknown script ops.

Strictly text-only: only sends textual script snippets to the local OpenAI-compatible
endpoint (never images or binary assets). Persists learned mappings to
`g:\Galaapk\rules\custom_rules.json` (or a custom path) for reuse across games.
"""
from __future__ import annotations

import json
import os
import re
import urllib.error
import urllib.request
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Dict, Iterable, List, Optional, Sequence, Tuple

from galaapk.ir.schema import IROp, IRProject, Opcode, STANDARD_OPCODES


DEFAULT_RULES_PATH = str(
    Path(__file__).resolve().parents[2] / "rules" / "custom_rules.json"
)

_CODE_FENCE_RE = re.compile(r"```(?:json)?\s*(.*?)\s*```", re.DOTALL | re.IGNORECASE)


@dataclass
class CustomRule:
    """Mapping from a (source_engine, unknown_command) pair to a standard IR opcode."""

    source_engine: str
    unknown_command: str
    target_op: str
    arg_map: Dict[str, Any] = field(default_factory=dict)
    notes: str = ""

    def __post_init__(self) -> None:
        self.source_engine = str(self.source_engine or "unknown").strip().lower()
        self.unknown_command = str(self.unknown_command or "").strip().lower()
        upper_op = str(self.target_op or "UNKNOWN").strip().upper()
        self.target_op = upper_op if upper_op in STANDARD_OPCODES else Opcode.UNKNOWN.value
        if self.arg_map is None:
            self.arg_map = {}

    @property
    def key(self) -> str:
        return make_rule_key(self.source_engine, self.unknown_command)

    def to_dict(self) -> Dict[str, Any]:
        return {
            "source_engine": self.source_engine,
            "unknown_command": self.unknown_command,
            "target_op": self.target_op,
            "arg_map": dict(self.arg_map),
            "notes": self.notes,
        }

    @classmethod
    def from_dict(cls, data: Dict[str, Any]) -> "CustomRule":
        return cls(
            source_engine=str(data.get("source_engine", "unknown")),
            unknown_command=str(data.get("unknown_command", "")),
            target_op=str(data.get("target_op", Opcode.UNKNOWN.value)),
            arg_map=dict(data.get("arg_map") or {}),
            notes=str(data.get("notes", "")),
        )


def make_rule_key(source_engine: str, unknown_command: str) -> str:
    return f"{source_engine.strip().lower()}::{unknown_command.strip().lower()}"


class RuleLibrary:
    """Persistent JSON-backed library of `(source_engine, unknown_command) -> CustomRule`."""

    def __init__(self, rules_path: str = DEFAULT_RULES_PATH) -> None:
        self.rules_path = rules_path
        self._rules: Dict[str, CustomRule] = {}
        self.load()

    def load(self) -> Dict[str, CustomRule]:
        self._rules = {}
        if not os.path.isfile(self.rules_path):
            return self._rules
        try:
            with open(self.rules_path, "r", encoding="utf-8") as f:
                data = json.load(f)
        except (OSError, json.JSONDecodeError):
            return self._rules

        raw_rules = data.get("rules") if isinstance(data, dict) else None
        if isinstance(raw_rules, dict):
            for k, v in raw_rules.items():
                if isinstance(v, dict):
                    rule = CustomRule.from_dict(v)
                    if rule.unknown_command:
                        self._rules[rule.key] = rule
                    elif "::" in k:
                        eng, cmd = k.split("::", 1)
                        rule.source_engine = eng.lower()
                        rule.unknown_command = cmd.lower()
                        self._rules[rule.key] = rule
        return self._rules

    def save(self) -> str:
        parent = os.path.dirname(os.path.abspath(self.rules_path))
        if parent:
            os.makedirs(parent, exist_ok=True)
        payload = {
            "version": 1,
            "rules": {
                k: rule.to_dict() for k, rule in sorted(self._rules.items())
            },
        }
        with open(self.rules_path, "w", encoding="utf-8") as f:
            json.dump(payload, f, ensure_ascii=False, indent=2)
        return self.rules_path

    def get(self, source_engine: str, unknown_command: str) -> Optional[CustomRule]:
        return self._rules.get(make_rule_key(source_engine, unknown_command))

    def upsert(self, rule: CustomRule) -> None:
        if rule.unknown_command:
            self._rules[rule.key] = rule

    def all_rules(self) -> Dict[str, CustomRule]:
        return dict(self._rules)


def _apply_arg_map(op: IROp, rule: CustomRule) -> Dict[str, Any]:
    """Map source attributes/params from an UNKNOWN IROp using rule.arg_map."""
    mapped: Dict[str, Any] = {}
    src_attrs = op.args.get("attrs") if isinstance(op.args.get("attrs"), dict) else {}
    raw_params = op.args.get("params", "")

    for dst_key, src_spec in rule.arg_map.items():
        if isinstance(src_spec, str):
            if src_spec in src_attrs:
                mapped[dst_key] = src_attrs[src_spec]
            elif src_spec in op.args:
                mapped[dst_key] = op.args[src_spec]
            elif src_spec == "$params":
                mapped[dst_key] = raw_params
            elif src_spec == "$raw":
                mapped[dst_key] = op.raw
            else:
                # Literal fallback value (e.g. "action": "show")
                mapped[dst_key] = src_spec
        else:
            mapped[dst_key] = src_spec

    # Preserve unmapped attributes under _original_command for traceability
    mapped.setdefault("_rule_source", rule.unknown_command)
    return mapped


def apply_rules_to_project(
    ir_project: IRProject,
    rules_path: str = DEFAULT_RULES_PATH,
) -> int:
    """Rewrite UNKNOWN ops in `ir_project` using saved rules in `rules_path`.

    Returns the number of ops resolved.
    """
    lib = RuleLibrary(rules_path=rules_path)
    resolved = 0
    remaining_unknown: List[IROp] = []

    for scene in ir_project.scenes:
        for idx, op in enumerate(scene.ops):
            if op.op != Opcode.UNKNOWN.value:
                continue
            cmd = str(op.args.get("command") or "").strip().lower()
            rule = lib.get(ir_project.source_engine, cmd)
            if rule and rule.target_op != Opcode.UNKNOWN.value:
                new_args = _apply_arg_map(op, rule)
                scene.ops[idx] = IROp(
                    op=rule.target_op,
                    args=new_args,
                    source_file=op.source_file,
                    source_line=op.source_line,
                    raw=op.raw,
                )
                resolved += 1
            else:
                remaining_unknown.append(op)

    ir_project.unknown_ops = remaining_unknown
    return resolved


def _http_json(
    url: str,
    payload: Optional[Dict[str, Any]] = None,
    timeout: float = 15.0,
) -> Dict[str, Any]:
    headers = {"Accept": "application/json"}
    data_bytes: Optional[bytes] = None
    method = "GET"
    if payload is not None:
        method = "POST"
        headers["Content-Type"] = "application/json"
        data_bytes = json.dumps(payload, ensure_ascii=False).encode("utf-8")

    req = urllib.request.Request(url, data=data_bytes, headers=headers, method=method)
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        body = resp.read().decode("utf-8", errors="replace")
        return json.loads(body)


def _extract_json_object(text: str) -> Optional[Dict[str, Any]]:
    """Extract a JSON object from an LLM response (handling optional ```json fences)."""
    cleaned = text.strip()
    m = _CODE_FENCE_RE.search(cleaned)
    if m:
        cleaned = m.group(1).strip()
    try:
        parsed = json.loads(cleaned)
        if isinstance(parsed, dict):
            return parsed
    except json.JSONDecodeError:
        pass
    # Fallback: locate outermost {...}
    start = cleaned.find("{")
    end = cleaned.rfind("}")
    if start != -1 and end > start:
        try:
            parsed = json.loads(cleaned[start : end + 1])
            if isinstance(parsed, dict):
                return parsed
        except json.JSONDecodeError:
            pass
    return None


def _group_unknown_snippets(
    unknown_ops: Sequence[IROp],
    max_commands: int = 25,
    max_examples_per_cmd: int = 3,
) -> Dict[str, List[str]]:
    grouped: Dict[str, List[str]] = {}
    for op in unknown_ops:
        cmd = str(op.args.get("command") or "").strip().lower()
        if not cmd:
            continue
        if cmd not in grouped and len(grouped) >= max_commands:
            continue
        bucket = grouped.setdefault(cmd, [])
        snippet = " ".join(str(op.raw or "").splitlines()).strip()[:200]
        if snippet and snippet not in bucket and len(bucket) < max_examples_per_cmd:
            bucket.append(snippet)
    return grouped


def analyze_unknown_ops_with_llm(
    unknown_ops: Sequence[IROp],
    endpoint: str = "http://127.0.0.1:1234",
    timeout: float = 15.0,
    source_engine: str = "unknown",
    rules_path: str = DEFAULT_RULES_PATH,
) -> Dict[str, Any]:
    """Send text-only unknown script snippets to a local OpenAI-compatible LLM,
    parse suggested IR mapping rules, and persist them to `custom_rules.json`.

    Never sends images or binary data. Fails gracefully when offline.
    """
    lib = RuleLibrary(rules_path=rules_path)
    grouped = _group_unknown_snippets(unknown_ops)
    # Filter out commands we already have rules for
    pending = {
        cmd: samples
        for cmd, samples in grouped.items()
        if lib.get(source_engine, cmd) is None
    }
    if not pending:
        return {
            "ok": True,
            "model": None,
            "endpoint": endpoint,
            "analyzed_commands": 0,
            "added_rules": {},
            "rules_path": rules_path,
            "message": "No new unknown commands to analyze.",
        }

    base_url = endpoint.rstrip("/")

    # 1. Discover available model via GET /v1/models
    try:
        models_resp = _http_json(f"{base_url}/v1/models", payload=None, timeout=timeout)
        models_data = models_resp.get("data") or []
        if not models_data or not isinstance(models_data, list):
            return {
                "ok": False,
                "endpoint": endpoint,
                "error": "No models returned by /v1/models",
                "added_rules": {},
                "rules_path": rules_path,
            }
        model_id = str(models_data[0].get("id") or "local-model")
    except (urllib.error.URLError, TimeoutError, OSError, ValueError, KeyError) as exc:
        return {
            "ok": False,
            "endpoint": endpoint,
            "error": f"Local LLM unavailable ({exc})",
            "added_rules": {},
            "rules_path": rules_path,
        }

    # 2. Send text-only prompt to POST /v1/chat/completions
    allowed_ops = sorted(STANDARD_OPCODES)
    system_prompt = (
        "You are a visual novel script transpiler assistant. "
        "Given unknown commands from a visual novel engine, map each command to one of the "
        f"standard IR opcodes: {', '.join(allowed_ops)}. "
        "Reply ONLY with a valid JSON object of the form: "
        '{"rules": {"<command>": {"target_op": "<OPCODE>", "arg_map": {"<ir_arg>": "<src_attr_or_literal>"}, "notes": "<brief reason>"}}}.'
    )
    user_payload_text = json.dumps(
        {
            "source_engine": source_engine,
            "unknown_commands": pending,
        },
        ensure_ascii=False,
        indent=2,
    )

    chat_req = {
        "model": model_id,
        "temperature": 0.1,
        "messages": [
            {"role": "system", "content": system_prompt},
            {"role": "user", "content": user_payload_text},
        ],
    }

    try:
        chat_resp = _http_json(
            f"{base_url}/v1/chat/completions",
            payload=chat_req,
            timeout=timeout,
        )
        choices = chat_resp.get("choices") or []
        content = ""
        if choices and isinstance(choices, list):
            msg = choices[0].get("message") or {}
            content = str(msg.get("content") or "")
    except (urllib.error.URLError, TimeoutError, OSError, ValueError, KeyError) as exc:
        return {
            "ok": False,
            "model": model_id,
            "endpoint": endpoint,
            "error": f"Chat completion request failed ({exc})",
            "added_rules": {},
            "rules_path": rules_path,
        }

    parsed = _extract_json_object(content)
    if not parsed:
        return {
            "ok": False,
            "model": model_id,
            "endpoint": endpoint,
            "error": "Could not parse JSON rules from LLM response",
            "added_rules": {},
            "rules_path": rules_path,
        }

    raw_map = parsed.get("rules") if isinstance(parsed.get("rules"), dict) else parsed
    added_rules: Dict[str, Dict[str, Any]] = {}
    for cmd_name, spec in raw_map.items():
        if not isinstance(spec, dict):
            continue
        target_op = str(spec.get("target_op") or "").strip().upper()
        if target_op not in STANDARD_OPCODES:
            continue
        rule = CustomRule(
            source_engine=source_engine,
            unknown_command=cmd_name,
            target_op=target_op,
            arg_map=dict(spec.get("arg_map") or {}),
            notes=str(spec.get("notes") or ""),
        )
        lib.upsert(rule)
        added_rules[rule.key] = rule.to_dict()

    if added_rules:
        lib.save()

    return {
        "ok": True,
        "model": model_id,
        "endpoint": endpoint,
        "analyzed_commands": len(pending),
        "added_rules": added_rules,
        "rules_path": rules_path,
    }
