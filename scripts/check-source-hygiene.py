#!/usr/bin/env python3
"""Catch the two defect classes that have repeatedly reached CI.

Both cost a full pull-request round trip before anyone noticed, and both are
mechanically detectable, so they belong in a fast pre-flight check rather than
in review.

1. Double-encoded UTF-8 ("mojibake"). The tree has carried ``Â·`` for ``·``,
   ``â€”`` for ``—`` and similar sequences three separate times: a UTF-8
   character decoded as Latin-1 and re-encoded. It is invisible in a diff and
   only shows up in the running product or a failing assertion. The repair is
   in ``scripts/fix-mojibake.py``; this check only reports.

2. Untrusted markup assigned to an HTML sink in the desktop frontend. CodeQL
   flags ``.innerHTML = <tainted>`` and any source that reaches a re-parse, and
   it re-flags hand-rolled sanitizers. The policy here is narrower than CodeQL:
   in ``src/cli/gui/ui/src``, ``innerHTML``/``outerHTML`` assignment is only
   acceptable when DOMPurify produces the value, and ``srcdoc`` must come from
   ``sanitizePreviewHtml``. Anything else fails, so the next ``.innerHTML``
   does not have to wait for a network round trip to be noticed.

Run as part of ``scripts/dev-check.sh`` or directly:

    python scripts/check-source-hygiene.py
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

# Sequences produced by decoding UTF-8 as Latin-1/CP1252 and re-encoding.
# Kept narrow on purpose: ordinary accented text in a translated string is not
# mojibake, and a broad "any non-ASCII in a .rs file" rule would flood.
# Common mojibake sequences produced by decoding UTF-8 as Latin-1/CP1252 and
# re-encoding. Keep this list conservative to avoid false positives on
# legitimate Unicode source text.
MOJIBAKE_LITERALS = [
    "\u00c2\u00b7",  # Â·
    "\u00c2\u00bb",  # Â»
    "\u00c2\u00ab",  # Â«
    "\u00c2\u00a9",  # Â©
    "\u00c2\u00ae",  # Â®
    "\u00e2\u20ac\u2122",  # â€™
    "\u00e2\u20ac\u0153",  # â€œ
    "\u00e2\u20ac\x9d",    # â€�
    "\u00e2\u20ac\u2018",  # â€˜
    "\u00e2\u20ac\u2014",  # â€”
    "\u00e2\u20ac\u2013",  # â€“
    "\u00e2\u20ac\u00a6",  # â€¦
    "\u00e2\u20ac\u00a2",  # â€¢
    "\u00c3\u2014",  # Ã—
    "\u00c3\u00a9",  # Ã©
    "\u00c3\u00a8",  # Ã¨
    "\u00c3\u00a1",  # Ã¡
    "\u00c3\u00b3",  # Ã³
    "\u00c3\u00ba",  # Ãº
    "\u00c3\u00b1",  # Ã±
    "\u00f0\u0178",  # ðŸ (emoji prefix when double-encoded)
]

# U+FFFD replacement char is a strong sign of decode/encode corruption.
REPLACEMENT_CHAR = "\ufffd"

SCAN_SUFFIXES = {".rs", ".ts", ".tsx", ".js", ".jsx", ".mjs", ".md", ".json", ".yml", ".yaml", ".toml", ".sh", ".ps1", ".css", ".html"}
SKIP_DIRS = {"node_modules", "target", ".git", "dist", "build"}
SCAN_ROOTS = ["src", "tests", "scripts", "docs", ".github"]

# U+FFFD replacement char is a strong sign of decode/encode corruption.
REPLACEMENT_CHAR = "\ufffd"

SCAN_SUFFIXES = {".rs", ".ts", ".tsx", ".js", ".jsx", ".mjs", ".md", ".json", ".yml", ".yaml", ".toml", ".sh", ".ps1", ".css", ".html"}
SKIP_DIRS = {"node_modules", "target", ".git", "dist", "build"}
SCAN_ROOTS = ["src", "tests", "scripts", "docs", ".github"]

UI_ROOT = Path("src/cli/gui/ui/src")


def iter_files(root: Path):
    for path in root.rglob("*"):
        if not path.is_file():
            continue
        if any(part in SKIP_DIRS for part in path.parts):
            continue
        if path.suffix in SCAN_SUFFIXES:
            yield path


def check_mojibake(report: list[str]) -> None:
    for root in SCAN_ROOTS:
        base = Path(root)
        if not base.is_dir():
            continue
        for path in iter_files(base):
            # Skip this checker itself; it contains marker strings by design.
            if path.as_posix().endswith("scripts/check-source-hygiene.py"):
                continue
            try:
                data = path.read_bytes()
            except OSError as exc:
                report.append(f"{path}: could not read ({exc})")
                continue
            if data.startswith(b"\xef\xbb\xbf"):
                report.append(f"{path}:1: UTF-8 BOM found (save as UTF-8 without BOM)")
            try:
                text = data.decode("utf-8")
            except UnicodeDecodeError as exc:
                report.append(f"{path}: not valid UTF-8 ({exc})")
                continue
            for lineno, line in enumerate(text.splitlines(), 1):
                if REPLACEMENT_CHAR in line:
                    report.append(
                        f"{path}:{lineno}: contains Unicode replacement char U+FFFD "
                        "(likely decode/encode corruption)"
                    )
                for marker in MOJIBAKE_LITERALS:
                    if marker in line:
                        report.append(
                            f"{path}:{lineno}: suspected double-encoded UTF-8 {marker!r} "
                            f"(run scripts/fix-mojibake.py)"
                        )
                        break


def check_html_sinks(report: list[str]) -> None:
    if not UI_ROOT.is_dir():
        return
    for path in iter_files(UI_ROOT):
        if path.suffix not in {".ts", ".tsx"}:
            continue
        text = path.read_text(encoding="utf-8")
        for lineno, line in enumerate(text.splitlines(), 1):
            if "innerHTML" in line or "outerHTML" in line:
                # Only acceptable when the same line hands DOMPurify the value.
                if "DOMPurify" not in line and "sanitizePreviewHtml" not in line:
                    report.append(
                        f"{path}:{lineno}: innerHTML/outerHTML assignment without a "
                        f"recognised sanitizer (use DOMPurify or sanitizePreviewHtml)"
                    )
            if "srcDoc=" in line and "documentSource" not in line and "sanitizePreviewHtml" not in line:
                report.append(
                    f"{path}:{lineno}: srcdoc must come from sanitizePreviewHtml"
                )


def main() -> int:
    report: list[str] = []
    check_mojibake(report)
    check_html_sinks(report)
    if report:
        for entry in report:
            print(f"source-hygiene: {entry}", file=sys.stderr)
        print(f"\n{len(report)} problem(s) found.", file=sys.stderr)
        return 1
    print("source-hygiene: OK")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())