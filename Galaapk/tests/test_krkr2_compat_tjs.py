"""Static syntax & semantics audit for galaapk/krkr2_compat.tjs (TJS2)."""
import os
import re
import sys

TJS_PATH = os.path.join(
    os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "galaapk",
    "krkr2_compat.tjs",
)


def strip_comments_and_strings(src: str) -> str:
    """Replace string contents and comments with spaces while preserving newlines."""
    out = []
    i = 0
    n = len(src)
    while i < n:
        c = src[i]
        # Line comment
        if c == "/" and i + 1 < n and src[i + 1] == "/":
            while i < n and src[i] != "\n":
                out.append(" ")
                i += 1
            continue
        # Block comment
        if c == "/" and i + 1 < n and src[i + 1] == "*":
            out.append("  ")
            i += 2
            while i < n and not (src[i] == "*" and i + 1 < n and src[i + 1] == "/"):
                out.append("\n" if src[i] == "\n" else " ")
                i += 1
            if i + 1 < n:
                out.append("  ")
                i += 2
            continue
        # String literal
        if c in ('"', "'"):
            q = c
            out.append(q)
            i += 1
            while i < n:
                ch = src[i]
                if ch == "\\" and i + 1 < n:
                    out.append("  ")
                    i += 2
                    continue
                if ch == q:
                    out.append(q)
                    i += 1
                    break
                out.append("\n" if ch == "\n" else " ")
                i += 1
            continue
        out.append(c)
        i += 1
    return "".join(out)


def check_balanced_delimiters(stripped: str) -> list[str]:
    errors = []
    stack = []
    pairs = {")": "(", "]": "[", "}": "{"}
    line = 1
    for ch in stripped:
        if ch == "\n":
            line += 1
        elif ch in "([{":
            stack.append((ch, line))
        elif ch in ")]}":
            if not stack or stack[-1][0] != pairs[ch]:
                top = stack[-1] if stack else ("EOF", 0)
                errors.append(f"Mismatched '{ch}' at line {line} (top={top})")
            else:
                stack.pop()
    for ch, ln in stack:
        errors.append(f"Unclosed '{ch}' opened at line {ln}")
    return errors


def check_tjs2_gotchas(src: str, stripped: str) -> list[str]:
    errors = []
    lines = stripped.splitlines()
    raw_lines = src.splitlines()

    for idx, line in enumerate(lines, 1):
        # 1. No `finally` in TJS2
        if re.search(r"\bfinally\b", line):
            errors.append(f"Line {idx}: 'finally' is not valid TJS2 syntax: {raw_lines[idx-1].strip()}")
        # 2. No `let` or `const` in TJS2
        if re.search(r"\b(let|const)\s+[A-Za-z_]", line):
            errors.append(f"Line {idx}: 'let'/'const' is not valid TJS2 syntax: {raw_lines[idx-1].strip()}")
        # 3. No `undefined` identifier comparison (use void or typeof ... == "undefined")
        if re.search(r"(===|!==|==|!=)\s*undefined\b", line):
            errors.append(f"Line {idx}: bare 'undefined' is invalid in TJS2 (use void or typeof): {raw_lines[idx-1].strip()}")
        # 4. Function default parameters must be literals (no %[], [], new)
        m = re.search(r"\bfunction\b[^(]*\(([^)]*)\)", line)
        if m:
            params = m.group(1)
            if re.search(r"=\s*(%\[|\[|new\b)", params):
                errors.append(f"Line {idx}: non-literal default parameter in TJS2: {raw_lines[idx-1].strip()}")
        # 5. Check every .substring( call has 1 arg or explicit length arg
        for sm in re.finditer(r"\.substring\s*\(([^)]*)\)", raw_lines[idx - 1]):
            args = [a.strip() for a in sm.group(1).split(",") if a.strip()]
            if len(args) == 2:
                # 2nd arg in TJS2 is LENGTH; verify it's end - start or take
                if not ("-" in args[1] or args[1] in ("take", "len", "count", "1")):
                    errors.append(
                        f"Line {idx}: suspicious 2-arg substring({sm.group(1)}) — verify 2nd arg is LENGTH: {raw_lines[idx-1].strip()}"
                    )
    return errors


def check_required_features(src: str) -> list[str]:
    required = [
        "System.exceptionHandler",
        "crash_report.json",
        "[GALAAPK_CRASH]",
        "galaapk_config.tjs",
        "rightClickGesture",
        "fontFace",
        "keepOriginalAspect",
        "crashServerUrl",
        "Plugins.link",
        "Plugins.unlink",
        "libwuvorbis.so",
        "_galaapk_pluginMap",
        "Layer.beginTransition",
        "_galaapk_resolveValidFont",
        "_galaapk_ensureLayerFontValid",
        "galaapk_font.ttc",
        "galaapk_font.ttf",
        "galaapk_font.otf",
        "MiSansVF.ttf",
        "crossfade",
        "onKeyDown",
        "onTouchDown",
        "onTouchUp",
        "onMouseDown",
        "setRecordLabel",
        "autoLabelCount",
        "lastNonAutoLabel",
        "sameLineEs",
        "class KAGParser",
    ]
    missing = [tok for tok in required if tok not in src]
    return [f"Missing required token: {m}" for m in missing]


def main() -> int:
    with open(TJS_PATH, "r", encoding="utf-8") as f:
        src = f.read()

    stripped = strip_comments_and_strings(src)
    errors = []
    errors.extend(check_balanced_delimiters(stripped))
    errors.extend(check_tjs2_gotchas(src, stripped))
    errors.extend(check_required_features(src))

    if errors:
        print(f"FAIL: {len(errors)} issue(s) found in {TJS_PATH}:")
        for e in errors:
            print("  -", e)
        return 1

    print(f"PASS: {TJS_PATH} ({len(src.splitlines())} lines) passed all TJS2 syntax & feature audits.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
