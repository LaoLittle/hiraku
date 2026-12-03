"""Local Vision LLM screenshot gatekeeper with SHA-256 persistent caching.

Evaluates screenshots via a local OpenAI-compatible vision endpoint
(default: http://127.0.0.1:1234) before any agent inspects or links them.

CLI usage:
    python -m galaapk.image_gatekeeper <image_path> [--question "..."] [--endpoint http://127.0.0.1:1234]
"""
from __future__ import annotations

import argparse
import base64
import hashlib
import json
import os
import re
import sys
import urllib.error
import urllib.request
from datetime import datetime, timezone
from typing import Any, Dict, List, Optional, Tuple


DEFAULT_ENDPOINT = "http://127.0.0.1:1234"
DEFAULT_QUESTION = (
    "Verify technical UI rendering: orientation (landscape/portrait), "
    "whether title screen / dialogue box / CJK text / buttons / error dialogs "
    "render cleanly without garbled glyphs, overlap, or black screen."
)
DEFAULT_TIMEOUT = 60.0

_SYSTEM_PROMPT = (
    "You are a strict SFW content gatekeeper and technical UI rendering verifier for game screenshots.\n"
    "Respond with a SINGLE valid JSON object ONLY (no markdown, no extra commentary) with exactly two keys:\n"
    '  "safe": boolean — true ONLY if the image is strictly SFW (no nudity, no R18/NSFW, no sexual/ecchi/suggestive '
    "clothing, poses, or themes). If uncertain or borderline, set false.\n"
    '  "technical_summary": string — a concise, strictly sanitized plain-text technical UI/rendering report '
    "(screen orientation, whether UI/title/dialogue box/text/buttons/error dialogs appear cleanly, font clarity, "
    "any error message text, or rendering glitches). NEVER include explicit, anatomical, or suggestive descriptions."
)


def default_cache_path() -> str:
    """Return default cache path: g:\\Galaapk\\.cache\\image_gatekeeper_cache.json."""
    repo_root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    return os.path.join(repo_root, ".cache", "image_gatekeeper_cache.json")


def compute_sha256(image_path: str) -> str:
    """Compute hex SHA-256 digest of a file in streaming chunks."""
    h = hashlib.sha256()
    with open(image_path, "rb") as f:
        while True:
            chunk = f.read(1024 * 1024)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


def compute_question_hash(question: str) -> str:
    normalized = " ".join((question or "").strip().split())
    return hashlib.sha256(normalized.encode("utf-8")).hexdigest()[:16]


def _detect_mime_type(image_path: str, raw: bytes) -> str:
    if raw.startswith(b"\x89PNG\r\n\x1a\n"):
        return "image/png"
    if raw.startswith(b"\xff\xd8\xff"):
        return "image/jpeg"
    if raw.startswith(b"RIFF") and raw[8:12] == b"WEBP":
        return "image/webp"
    if raw.startswith((b"GIF87a", b"GIF89a")):
        return "image/gif"
    if raw.startswith(b"BM"):
        return "image/bmp"
    ext = os.path.splitext(image_path)[1].lower()
    return {
        ".png": "image/png",
        ".jpg": "image/jpeg",
        ".jpeg": "image/jpeg",
        ".webp": "image/webp",
        ".gif": "image/gif",
        ".bmp": "image/bmp",
    }.get(ext, "image/png")


def load_cache(cache_path: str) -> Dict[str, Any]:
    if not os.path.isfile(cache_path):
        return {}
    try:
        with open(cache_path, "r", encoding="utf-8") as f:
            data = json.load(f)
        return data if isinstance(data, dict) else {}
    except Exception:
        return {}


def save_cache(cache_path: str, cache_data: Dict[str, Any]) -> None:
    abs_path = os.path.abspath(cache_path)
    parent = os.path.dirname(abs_path)
    if parent:
        os.makedirs(parent, exist_ok=True)
    tmp_path = abs_path + ".tmp"
    with open(tmp_path, "w", encoding="utf-8") as f:
        json.dump(cache_data, f, ensure_ascii=False, indent=2)
    os.replace(tmp_path, abs_path)


def discover_model_id(
    endpoint: str = DEFAULT_ENDPOINT, timeout: float = 10.0
) -> Tuple[Optional[str], List[str], Optional[str]]:
    """Query GET <endpoint>/v1/models and return (selected_model_id, all_ids, error)."""
    base = endpoint.strip().rstrip("/")
    url = f"{base}/v1/models"
    req = urllib.request.Request(
        url,
        headers={"Accept": "application/json"},
        method="GET",
    )
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            raw = resp.read().decode("utf-8", errors="replace")
        parsed = json.loads(raw) if raw else {}
        items = parsed.get("data") if isinstance(parsed, dict) else None
        if not isinstance(items, list) or not items:
            return None, [], "No models returned by /v1/models"
        ids = [str(m.get("id")) for m in items if isinstance(m, dict) and m.get("id")]
        if not ids:
            return None, [], "No valid model IDs in /v1/models response"

        # Filter out embedding-only models if chat/vision models are present
        non_embed = [mid for mid in ids if "embed" not in mid.lower()]
        candidates = non_embed or ids

        # Prefer a vision-tagged model if multiple models are loaded
        vision_hints = (
            "vl",
            "vision",
            "pixtral",
            "llava",
            "minicpm",
            "qwen2-vl",
            "qwen2.5-vl",
            "gemma-3",
            "gemma-4",
            "gemma4",
            "internvl",
        )
        for mid in candidates:
            low = mid.lower()
            if any(h in low for h in vision_hints):
                return mid, ids, None
        return candidates[0], ids, None
    except urllib.error.HTTPError as exc:
        return None, [], f"HTTP {exc.code} from {url}: {exc.reason}"
    except urllib.error.URLError as exc:
        return None, [], f"Cannot reach {url}: {exc.reason}"
    except Exception as exc:
        return None, [], f"Model discovery failed: {exc}"


def _parse_llm_verdict(content: str) -> Tuple[bool, str, Optional[str]]:
    """Parse JSON verdict from LLM text response; fail closed (safe=False) on ambiguity."""
    text = (content or "").strip()
    if not text:
        return False, "Empty response from vision model.", "empty_response"

    # Strip optional <think>...</think> blocks from reasoning models
    text_no_think = re.sub(r"<think>.*?</think>", "", text, flags=re.S | re.I).strip()
    candidate = text_no_think or text

    # Strip markdown fences if present
    fence = re.search(r"```(?:json)?\s*(\{.*?\})\s*```", candidate, flags=re.S | re.I)
    if fence:
        candidate = fence.group(1).strip()
    else:
        # Extract outermost JSON object if surrounded by prose
        start = candidate.find("{")
        end = candidate.rfind("}")
        if start != -1 and end > start:
            candidate = candidate[start : end + 1]

    try:
        obj = json.loads(candidate)
    except Exception as exc:
        return (
            False,
            "Vision model returned non-JSON output; treated as unsafe by default.",
            f"json_parse_error: {exc}",
        )

    if not isinstance(obj, dict):
        return False, "Vision model output was not a JSON object.", "invalid_json_type"

    raw_safe = obj.get("safe")
    # Strict boolean check: only literal True is accepted as safe
    safe = raw_safe is True
    summary = str(obj.get("technical_summary") or "").strip()
    if not summary:
        summary = "No technical summary provided."
    return safe, summary, None


def _query_vision_llm(
    image_path: str,
    question: str,
    endpoint: str,
    model_id: str,
    timeout: float = DEFAULT_TIMEOUT,
) -> Tuple[bool, str, Optional[str]]:
    with open(image_path, "rb") as f:
        raw = f.read()
    mime = _detect_mime_type(image_path, raw)
    b64 = base64.b64encode(raw).decode("ascii")
    data_uri = f"data:{mime};base64,{b64}"

    user_prompt = (
        f"Technical verification question: {question}\n\n"
        'Return JSON ONLY: {"safe": true/false, "technical_summary": "..."}'
    )
    body = {
        "model": model_id,
        "temperature": 0.0,
        "max_tokens": 512,
        "messages": [
            {"role": "system", "content": _SYSTEM_PROMPT},
            {
                "role": "user",
                "content": [
                    {"type": "text", "text": user_prompt},
                    {"type": "image_url", "image_url": {"url": data_uri}},
                ],
            },
        ],
    }

    url = f"{endpoint.strip().rstrip('/')}/v1/chat/completions"
    payload = json.dumps(body, ensure_ascii=False).encode("utf-8")
    req = urllib.request.Request(
        url,
        data=payload,
        headers={
            "Content-Type": "application/json; charset=utf-8",
            "Accept": "application/json",
        },
        method="POST",
    )
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            resp_raw = resp.read().decode("utf-8", errors="replace")
        parsed = json.loads(resp_raw)
        choices = parsed.get("choices") or []
        if not choices:
            return False, "Vision model returned no choices.", "no_choices"
        msg = choices[0].get("message") or {}
        content = msg.get("content") or ""
        if isinstance(content, list):
            content = "".join(
                str(part.get("text", "")) for part in content if isinstance(part, dict)
            )
        return _parse_llm_verdict(str(content))
    except urllib.error.HTTPError as exc:
        err_detail = ""
        try:
            err_detail = exc.read().decode("utf-8", errors="replace")[:300]
        except Exception:
            pass
        return (
            False,
            f"Vision LLM HTTP error ({exc.code}).",
            f"HTTP {exc.code}: {exc.reason} {err_detail}".strip(),
        )
    except urllib.error.URLError as exc:
        return (
            False,
            "Local vision LLM endpoint unreachable; failing closed (safe=false).",
            f"URLError: {exc.reason}",
        )
    except Exception as exc:
        return (
            False,
            "Unexpected error querying vision LLM; failing closed (safe=false).",
            str(exc),
        )


def _make_note(safe: bool, error: Optional[str] = None) -> str:
    if safe:
        return "Image verified SFW; safe for inspection."
    base = (
        "UNSAFE or unverified image: do NOT read, open, link, or echo the image file path. "
        "Report ONLY the sanitized technical_summary."
    )
    if error:
        return f"{base} (gatekeeper error: {error})"
    return base


def evaluate_image(
    image_path: str,
    question: Optional[str] = None,
    endpoint: str = DEFAULT_ENDPOINT,
    model: Optional[str] = None,
    cache_path: Optional[str] = None,
    use_cache: bool = True,
    timeout: float = DEFAULT_TIMEOUT,
) -> Dict[str, Any]:
    """Evaluate an image for SFW safety & sanitized technical UI summary with SHA-256 caching."""
    if not os.path.isfile(image_path):
        return {
            "safe": False,
            "sha256": "",
            "cached": False,
            "technical_summary": "Target image file does not exist.",
            "note": _make_note(False, error="file_not_found"),
        }

    q = (question or DEFAULT_QUESTION).strip()
    sha256 = compute_sha256(image_path)
    q_hash = compute_question_hash(q)
    cache_key = f"{sha256}:{q_hash}"
    c_path = cache_path or default_cache_path()

    cache_data = load_cache(c_path) if use_cache else {}
    if use_cache and cache_key in cache_data:
        entry = cache_data[cache_key]
        if isinstance(entry, dict) and isinstance(entry.get("safe"), bool):
            safe = entry["safe"] is True
            return {
                "safe": safe,
                "sha256": sha256,
                "cached": True,
                "technical_summary": str(entry.get("technical_summary") or ""),
                "note": _make_note(safe),
            }

    model_id = model
    if not model_id:
        discovered, _all_models, disc_err = discover_model_id(
            endpoint=endpoint, timeout=min(timeout, 10.0)
        )
        if not discovered:
            return {
                "safe": False,
                "sha256": sha256,
                "cached": False,
                "technical_summary": "Local vision LLM unavailable; image cannot be verified.",
                "note": _make_note(False, error=disc_err),
            }
        model_id = discovered

    safe, summary, query_err = _query_vision_llm(
        image_path=image_path,
        question=q,
        endpoint=endpoint,
        model_id=model_id,
        timeout=timeout,
    )

    # Only cache successful LLM verdicts (do not cache transient connection failures)
    if query_err is None and use_cache:
        cache_data[cache_key] = {
            "safe": safe,
            "sha256": sha256,
            "question_hash": q_hash,
            "technical_summary": summary,
            "model": model_id,
            "timestamp": datetime.now(timezone.utc).isoformat(),
        }
        try:
            save_cache(c_path, cache_data)
        except Exception:
            pass

    return {
        "safe": safe,
        "sha256": sha256,
        "cached": False,
        "technical_summary": summary,
        "note": _make_note(safe, error=query_err),
    }


def main(argv: Optional[List[str]] = None) -> int:
    parser = argparse.ArgumentParser(
        description="Local Vision LLM SFW gatekeeper & UI summary tool with SHA-256 cache."
    )
    parser.add_argument("image_path", help="Path to the screenshot/image to evaluate.")
    parser.add_argument(
        "--question",
        default=DEFAULT_QUESTION,
        help="Technical UI verification question to ask the vision model.",
    )
    parser.add_argument(
        "--endpoint",
        default=DEFAULT_ENDPOINT,
        help=f"OpenAI-compatible local LLM base URL (default: {DEFAULT_ENDPOINT})",
    )
    parser.add_argument(
        "--model",
        default=None,
        help="Optional explicit model ID (auto-discovered from /v1/models if omitted).",
    )
    parser.add_argument(
        "--cache-path",
        default=None,
        help="Optional path to persistent JSON cache file.",
    )
    parser.add_argument(
        "--no-cache",
        action="store_true",
        help="Bypass cache read/write for this invocation.",
    )
    parser.add_argument(
        "--timeout",
        type=float,
        default=DEFAULT_TIMEOUT,
        help=f"HTTP timeout in seconds (default: {DEFAULT_TIMEOUT})",
    )
    args = parser.parse_args(argv)

    result = evaluate_image(
        image_path=args.image_path,
        question=args.question,
        endpoint=args.endpoint,
        model=args.model,
        cache_path=args.cache_path,
        use_cache=not args.no_cache,
        timeout=args.timeout,
    )
    # Never echo image_path in stdout (especially when safe=False)
    sys.stdout.write(json.dumps(result, ensure_ascii=False, indent=2) + "\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
