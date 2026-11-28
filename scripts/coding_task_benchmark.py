"""Measure a small coding task through AlphaCode's public CLI."""

import argparse
import json
import os
from pathlib import Path
import platform
import shutil
import statistics
import subprocess
import sys
import tempfile
import time


BUGGY_SOURCE = '''def batches(items, size):
    """Yield consecutive lists containing up to size items each."""
    for start in range(0, len(items), size):
        yield items[start:start + size]
'''

PROMPT = (
    "Fix batches.py so batches accepts any iterable, including a single-pass "
    "iterator, consumes it lazily, and raises ValueError for nonpositive sizes. "
    "Keep the public signature and continue yielding lists in input order. "
    "Change only batches.py."
)

VALIDATOR = '''import runpy
import sys

batches = runpy.run_path(sys.argv[1])["batches"]
assert list(batches([1, 2, 3], 2)) == [[1, 2], [3]]
assert list(batches(iter(()), 3)) == []
seen = []

def items():
    for item in range(5):
        seen.append(item)
        yield item

chunks = batches(items(), 2)
assert seen == []
assert next(chunks) == [0, 1]
assert seen == [0, 1]
assert list(chunks) == [[2, 3], [4]]
for invalid_size in (0, -1):
    try:
        list(batches(iter(()), invalid_size))
    except ValueError:
        pass
    else:
        raise AssertionError(f"accepted invalid size {invalid_size}")
print("coding-task-checks-completed")
'''


def validate(source):
    result = subprocess.run(
        [sys.executable, "-I", "-c", VALIDATOR, str(source)],
        capture_output=True,
        timeout=10,
    )
    return (
        result.returncode == 0
        and result.stdout.splitlines()[-1:] == [b"coding-task-checks-completed"]
    )


def run_trial(binary, args):
    with tempfile.TemporaryDirectory(prefix="alphacode-coding-benchmark-") as directory:
        source = Path(directory) / "batches.py"
        source.write_text(BUGGY_SOURCE, encoding="utf-8")
        command = [
            binary, "run", "--ndjson", "--quiet", "--no-update", "--no-selfdev",
            "--provider", args.provider, "--tools", "read,write,apply_patch",
        ]
        if args.model is not None:
            command.extend(["--model", args.model])
        command.append(PROMPT)
        started = time.monotonic()
        try:
            result = subprocess.run(
                command, cwd=directory, capture_output=True, text=True,
                encoding="utf-8", errors="replace", timeout=args.timeout,
                env=dict(os.environ, ALPHACODE_RUN_AUTO_POKE="0"),
            )
        except subprocess.TimeoutExpired:
            return {"status": "agent_timeout", "seconds": time.monotonic() - started}
        seconds = time.monotonic() - started
        done = next((event for event in reversed(parse_events(result.stdout))
                     if event.get("type") == "done"), None)
        status = "agent_failed"
        if result.returncode == 0 and done is not None:
            try:
                status = "passed" if validate(source) else "validation_failed"
            except subprocess.TimeoutExpired:
                status = "validation_timeout"
        return {
            "status": status,
            "seconds": seconds,
            "exit_code": result.returncode,
            "reported_provider": done.get("provider") if done is not None else None,
            "reported_model": done.get("model") if done is not None else None,
            "usage": done.get("usage") if done is not None else None,
        }


def parse_events(output):
    events = []
    for line in output.splitlines():
        try:
            event = json.loads(line)
        except ValueError:
            continue
        if isinstance(event, dict):
            events.append(event)
    return events


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", default="alphacode")
    parser.add_argument("--provider", required=True)
    parser.add_argument("--model", help="pin a model or use the provider default when omitted")
    parser.add_argument("--trials", type=int, default=3)
    parser.add_argument("--timeout", type=int, default=120)
    args = parser.parse_args()
    if args.trials < 1 or args.timeout < 1:
        parser.error("--trials and --timeout must be positive")
    binary = shutil.which(args.binary)
    if binary is None:
        parser.error(f"cannot find executable {args.binary!r}")
    binary = str(Path(binary).resolve())
    version = subprocess.check_output([binary, "--version"], text=True, timeout=10).strip()
    trials = [run_trial(binary, args) for _ in range(args.trials)]
    passed_seconds = [trial["seconds"] for trial in trials if trial["status"] == "passed"]
    report = {
        "task": "lazy-batches-v1",
        "version": version,
        "platform": platform.platform(),
        "python": platform.python_version(),
        "provider": args.provider,
        "model": args.model,
        "timeout_seconds": args.timeout,
        "passed": len(passed_seconds),
        "median_passing_seconds": statistics.median(passed_seconds) if passed_seconds else None,
        "trials": trials,
    }
    print(json.dumps(report, indent=2))
    return 0 if len(passed_seconds) == len(trials) else 1


if __name__ == "__main__":
    sys.exit(main())
