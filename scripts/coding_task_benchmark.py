"""Measure a small coding task through AlphaCode's public CLI.

Correctness, exit kind, and wall-clock are reported as separate dimensions.
A run that ends PARTIAL (the headless continuation budget was spent and the
run stopped instead of looping) is neither a clean exit nor a timeout: it
can still have produced a correct fix, and counting it as a failure or a
hang would read the bounded-continuation behaviour as a regression.
"""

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


def partial_marker(events, stderr):
    """Return the partial-exit reason, or None for a non-partial exit.

    The headless exit contract marks a budget-spent stop with
    ``"partial": true`` on an NDJSON event (with a ``reason``); the plain
    text path prints a ``PARTIAL`` line to stderr instead. Accept both so
    the harness classifies either output mode.
    """
    for event in events:
        if event.get("partial") is True:
            return str(event.get("reason") or "partial")
    if any(line.startswith("PARTIAL") for line in stderr.splitlines()):
        return "partial"
    return None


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
            return {
                "status": "agent_timeout",
                "correct": False,
                "exit_kind": "timeout",
                "partial": False,
                "partial_reason": None,
                "seconds": time.monotonic() - started,
            }
        seconds = time.monotonic() - started
        events = parse_events(result.stdout)
        done = next((event for event in reversed(events)
                     if event.get("type") == "done"), None)
        reason = partial_marker(events, result.stderr)
        status = "agent_failed"
        correct = False
        if result.returncode == 0 and done is not None:
            try:
                correct = validate(source)
                status = "passed" if correct else "validation_failed"
            except subprocess.TimeoutExpired:
                status = "validation_timeout"
        if reason is not None:
            exit_kind = "partial"
        elif result.returncode == 0 and done is not None:
            exit_kind = "clean"
        else:
            exit_kind = "failed"
        return {
            "status": status,
            "correct": correct,
            "exit_kind": exit_kind,
            "partial": reason is not None,
            "partial_reason": reason,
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
    clean_passed_seconds = [
        trial["seconds"] for trial in trials
        if trial["status"] == "passed" and trial["exit_kind"] == "clean"
    ]
    all_seconds = [trial["seconds"] for trial in trials]
    report = {
        "task": "lazy-batches-v1",
        "version": version,
        "platform": platform.platform(),
        "python": platform.python_version(),
        "provider": args.provider,
        "model": args.model,
        "timeout_seconds": args.timeout,
        # Separate dimensions: a correct-but-partial trial counts under
        # "correct"/"passed" and "partial_exits", never as a timeout.
        "passed": len(passed_seconds),
        "correct": sum(1 for trial in trials if trial["correct"]),
        "clean_exits": sum(1 for trial in trials if trial["exit_kind"] == "clean"),
        "partial_exits": sum(1 for trial in trials if trial["exit_kind"] == "partial"),
        "timeouts": sum(1 for trial in trials if trial["exit_kind"] == "timeout"),
        "failed_exits": sum(1 for trial in trials if trial["exit_kind"] == "failed"),
        "median_passing_seconds": statistics.median(passed_seconds) if passed_seconds else None,
        "median_clean_passing_seconds": (
            statistics.median(clean_passed_seconds) if clean_passed_seconds else None
        ),
        "median_wall_clock_seconds": statistics.median(all_seconds) if all_seconds else None,
        "trials": trials,
    }
    print(json.dumps(report, indent=2))
    return 0 if len(passed_seconds) == len(trials) else 1


if __name__ == "__main__":
    sys.exit(main())
