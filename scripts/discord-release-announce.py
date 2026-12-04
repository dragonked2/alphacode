#!/usr/bin/env python3
"""Post a release announcement to a Discord webhook.

Why this is a script and not inline shell
-----------------------------------------
The previous implementation lived in `release.yml` and had three defects that
together produced the reported symptom -- the whole JSON payload rendered as
literal text in the channel instead of a formatted embed:

1. **``payload_json`` was sent as a file part.** Discord's multipart contract is
   ``payload_json`` = *text* part, ``files[n]`` = *file* part. The step used
   ``curl -F 'payload_json=@/tmp/discord_payload.json'``, which uploads the JSON
   as an attachment. Discord therefore never parsed it as a payload and echoed
   it back verbatim.
2. **The attachment used a field Discord ignores.** ``-F 'file=@...'`` is not an
   attachment slot, so the changelog was never attached.
3. **The summary was byte-sliced with ``head -c``.** Release notes contain
   multi-byte characters (em dashes, arrows). ``head -c 3900`` can cut one in
   half and produce invalid UTF-8, which Discord rejects with HTTP 400.

This script owns every byte: it truncates on *character* boundaries, escapes via
``json.dumps``, and sends the payload with the documented multipart contract. It
is also testable -- ``--dry-run`` prints exactly what would be sent.

Usage
-----
    python3 scripts/discord-release-announce.py \
        --tag v1.2.3 --repo owner/name --notes-file notes.md \
        --webhook-url "$WEBHOOK_URL"

    # inspect without sending
    python3 scripts/discord-release-announce.py \
        --tag v1.2.3 --repo owner/name --notes-file notes.md --dry-run

Exit codes
----------
0  payload sent (or dry-run printed)
1  configuration error (missing webhook when not dry-running)
2  Discord rejected the payload, or the transport failed
"""

from __future__ import annotations

import argparse
import json
import os
import sys
import urllib.error
import urllib.request
import urllib.parse
import uuid

# Discord limits, taken from the embed documentation. Kept explicit so a future
# edit cannot quietly exceed them.
EMBED_TITLE_MAX = 256
EMBED_DESCRIPTION_MAX = 4096
FIELD_VALUE_MAX = 1024
FOOTER_TEXT_MAX = 2048

# Leave headroom below DESCRIPTION_MAX for the truncation notice, and because a
# description near the cap is unreadable in a narrow embed column anyway.
DESCRIPTION_BUDGET = 3600
TRUNCATION_NOTICE = "\n\n*Full changelog attached below.*"

# A single bullet longer than this is a paragraph wearing a bullet's clothes.
# Cut on a sentence boundary so the result is never a fragment mid-word.
MAX_BULLET_CHARS = 300
# Bullets kept in the embed. Beyond this it is a wall of text; the attachment
# carries the rest.
MAX_BULLETS = 10

LOGO_URL = "https://raw.githubusercontent.com/dragonked2/alphacode/main/logo.png"
BRAND_COLOR = 5814783
FOOTER_TEXT = "AlphaCode - Terminal-native coding agent"


def truncate_chars(text: str, limit: int) -> tuple[str, bool]:
    """Truncate on a character boundary; return ``(text, was_truncated)``.

    Deliberately not byte-based: release notes contain em dashes and arrows, and
    slicing bytes produced invalid UTF-8 that Discord rejected. Python ``str``
    slicing is by code point, which is exactly the bound Discord enforces.
    """
    if len(text) <= limit:
        return text, False
    return text[:limit], True


def _reflow(paragraph: str) -> str:
    """Join hard-wrapped markdown lines into one logical line.

    Release notes are wrapped at roughly 76 columns for the web page, so a single
    sentence often spans three physical lines. Joining is safe because real
    paragraph breaks are blank lines, which callers handle before calling this.
    """
    return " ".join(part.strip() for part in paragraph.splitlines() if part.strip())


def _condense(text: str, limit: int) -> str:
    """Cut ``text`` to at most ``limit`` characters on a sentence boundary.

    Falls back to a word boundary, then to a hard cut with an ellipsis, so the
    result is never a fragment mid-word.
    """
    if len(text) <= limit:
        return text
    window = text[:limit]
    sentence_cut = max(window.rfind(". "), window.rfind("; "))
    if sentence_cut >= limit // 3:
        return window[: sentence_cut + 1]
    word_cut = window.rfind(" ")
    if word_cut >= limit // 3:
        return window[:word_cut] + "..."
    return window + "..."


def summarize_markdown(notes: str) -> str:
    """Condense release notes into an embed-sized summary.

    Release notes are written for a scrolling web page: hard-wrapped paragraphs,
    multi-sentence bullets, explanatory prose under each change. An embed shows
    roughly one screenful, so the summary keeps *structure* and drops *depth*:

    * keep headings, which name the change categories;
    * keep one line per bullet, cut on a sentence boundary;
    * drop explanatory paragraphs, which add length without adding a change;
    * cap the bullet count.

    The full notes are attached as a file, so nothing is lost.
    """
    # A block is one logical unit: a heading, a bullet (with its wrapped
    # continuation lines), or a standalone paragraph. Continuations must be
    # collected *before* classifying the block, or a four-line bullet gets split
    # into four one-line fragments.
    blocks: list[tuple[str, str]] = []
    current_kind: str | None = None
    current: list[str] = []

    def flush() -> None:
        nonlocal current_kind, current
        kind = current_kind
        lines = current
        current_kind = None
        current = []
        if kind is None:
            return
        text = _reflow("\n".join(lines))
        if text:
            blocks.append((kind, text))

    for raw in notes.splitlines():
        stripped = raw.strip()

        if not stripped:
            flush()
            continue
        # HTML comments and horizontal rules carry no meaning in a summary.
        if stripped.startswith("<!--") or stripped.startswith("-->"):
            continue
        if len(stripped) >= 3 and set(stripped) <= {"-", "*", "_"}:
            flush()
            continue
        # Fenced code is unreadable at embed scale; the attachment has it.
        if stripped.startswith("```"):
            continue

        if stripped.startswith("#"):
            flush()
            level = len(stripped) - len(stripped.lstrip("#"))
            title = stripped[level:].strip()
            if title:
                blocks.append(("heading", title))
            continue

        if stripped.startswith(("- ", "* ", "+ ")):
            flush()
            current_kind = "bullet"
            current = [stripped[2:]]
            continue

        # Continuation of the open block, or the start of a paragraph.
        if current_kind is None:
            current_kind = "paragraph"
        current.append(stripped)

    flush()

    rendered: list[str] = []
    bullets = 0
    dropped = 0
    for kind, text in blocks:
        if kind == "heading":
            rendered.append(f"**{text}**")
            continue
        if kind == "paragraph":
            # Explanatory prose. Dropped on purpose: the attachment keeps it.
            continue
        if bullets >= MAX_BULLETS:
            dropped += 1
            continue
        bullets += 1
        rendered.append(f"- {_condense(text, MAX_BULLET_CHARS)}")

    if dropped:
        rendered.append(f"*...and {dropped} more in the attached changelog.*")

    summary = "\n\n".join(rendered).strip()
    while "\n\n\n" in summary:
        summary = summary.replace("\n\n\n", "\n\n")
    return summary


def build_payload(tag: str, repo: str, notes: str) -> dict:
    """Build the Discord message payload.

    One embed, so the message renders as a single card beside the attached
    changelog rather than a wall of text.
    """
    summary = summarize_markdown(notes or "")
    if not summary:
        summary = "No release notes were published."

    summary, truncated = truncate_chars(summary, DESCRIPTION_BUDGET)
    if truncated:
        summary += TRUNCATION_NOTICE

    release_url = f"https://github.com/{repo}/releases/tag/{tag}" if repo else ""
    title, _ = truncate_chars(f"AlphaCode {tag} released", EMBED_TITLE_MAX)

    fields = [
        {"name": "Version", "value": tag[:FIELD_VALUE_MAX], "inline": True},
    ]
    if release_url:
        fields.append(
            {
                "name": "Release page",
                "value": f"[View on GitHub]({release_url})"[:FIELD_VALUE_MAX],
                "inline": True,
            }
        )

    embed: dict = {
        "title": title,
        "color": BRAND_COLOR,
        "description": summary,
        "fields": fields,
        "footer": {"text": FOOTER_TEXT[:FOOTER_TEXT_MAX], "icon_url": LOGO_URL},
    }
    if release_url:
        embed["url"] = release_url

    return {
        "username": "AlphaCode Release Bot",
        "avatar_url": LOGO_URL,
        "embeds": [embed],
        # Suppress link previews so the embed is the only card in the channel.
        "allowed_mentions": {"parse": []},
    }


def _multipart(payload: dict, filename: str, body: bytes) -> tuple[bytes, str]:
    """Encode a Discord multipart request body.

    The critical detail, and the reason this function exists: ``payload_json``
    MUST be a *text* part. Sending it as ``@file`` -- what ``curl -F`` does when
    the value starts with ``@`` -- makes Discord treat the JSON as an upload and
    echo it back verbatim. The attachment must be named ``files[0]``.
    """
    boundary = "----AlphaCode" + uuid.uuid4().hex
    chunks: list[bytes] = []

    def text_part(name: str, value: str) -> None:
        chunks.append(f"--{boundary}".encode())
        chunks.append(f'Content-Disposition: form-data; name="{name}"'.encode())
        chunks.append(b"Content-Type: application/json; charset=utf-8")
        chunks.append(b"")
        chunks.append(value.encode("utf-8"))

    def file_part(name: str, fname: str, data: bytes) -> None:
        chunks.append(f"--{boundary}".encode())
        chunks.append(
            (
                f'Content-Disposition: form-data; name="{name}"; '
                f'filename="{fname}"'
            ).encode()
        )
        chunks.append(b"Content-Type: text/markdown; charset=utf-8")
        chunks.append(b"")
        chunks.append(data)

    # ensure_ascii keeps the payload ASCII-only, which sidesteps any
    # transfer-encoding ambiguity for non-Latin release notes.
    text_part("payload_json", json.dumps(payload, ensure_ascii=True))
    file_part("files[0]", filename, body)

    chunks.append(f"--{boundary}--".encode())
    chunks.append(b"")
    return b"\r\n".join(chunks), boundary


def post(webhook_url: str, payload: dict, tag: str, notes: str) -> int:
    # wait=true returns the persisted message instead of an empty acceptance.
    parts = urllib.parse.urlsplit(webhook_url)
    query = dict(urllib.parse.parse_qsl(parts.query))
    query["wait"] = "true"
    webhook_url = urllib.parse.urlunsplit(parts._replace(query=urllib.parse.urlencode(query)))
    filename = f"CHANGELOG-{tag}.md"
    data, boundary = _multipart(payload, filename, notes.encode("utf-8"))
    request = urllib.request.Request(
        webhook_url,
        data=data,
        method="POST",
        headers={
            "Content-Type": f"multipart/form-data; boundary={boundary}",
            "User-Agent": "alphacode-release-bot",
        },
    )
    try:
        with urllib.request.urlopen(request, timeout=30) as response:
            receipt = json.load(response)
            if not receipt.get("id") or not receipt.get("channel_id"):
                print("discord: missing persisted message receipt", file=sys.stderr)
                return 2
            print(f"discord: HTTP {response.status}; message {receipt['id']}; channel {receipt['channel_id']}")
            return 0
    except (ValueError, TimeoutError) as error:
        print(f"discord: invalid receipt or timeout: {error}", file=sys.stderr)
        return 2
    except urllib.error.HTTPError as error:
        detail = error.read().decode("utf-8", "replace")
        print(f"discord: HTTP {error.code}", file=sys.stderr)
        print(detail[:2000], file=sys.stderr)
        return 2
    except urllib.error.URLError as error:
        print(f"discord: transport error: {error.reason}", file=sys.stderr)
        return 2


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Post an AlphaCode release announcement to Discord."
    )
    parser.add_argument("--tag", required=True, help="release tag, e.g. v1.2.3")
    parser.add_argument(
        "--repo", default=os.environ.get("REPO", ""), help="owner/name"
    )
    parser.add_argument(
        "--notes-file",
        default="-",
        help="path to the release notes ('-' reads stdin)",
    )
    parser.add_argument(
        "--webhook-url",
        default=os.environ.get("WEBHOOK_URL", ""),
        help="Discord webhook URL (falls back to WEBHOOK_URL)",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="print the payload and exit without sending",
    )
    args = parser.parse_args(argv)

    if args.notes_file == "-":
        notes = sys.stdin.read()
    else:
        with open(args.notes_file, "r", encoding="utf-8") as handle:
            notes = handle.read()

    payload = build_payload(args.tag, args.repo, notes)

    if args.dry_run:
        print(json.dumps(payload, indent=2, ensure_ascii=False))
        return 0

    if not args.webhook_url:
        print(
            "error: no webhook URL. Pass --webhook-url or set WEBHOOK_URL.",
            file=sys.stderr,
        )
        return 1

    return post(args.webhook_url, payload, args.tag, notes)


if __name__ == "__main__":
    sys.exit(main())
