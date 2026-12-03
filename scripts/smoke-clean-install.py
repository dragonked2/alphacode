#!/usr/bin/env python3
"""Exercise the actual client spawn path with no inherited configuration."""
import argparse
import hashlib
import json
import os
import re
from pathlib import Path
import subprocess
import tempfile
import time


def wait_for(predicate, seconds, description):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if predicate():
            return
        time.sleep(0.2)
    raise RuntimeError(f"Timed out: {description}")


def verify_checksum(archive, sums):
    entries = {}
    for line in sums.read_text().splitlines():
        digest, name = line.split(maxsplit=1)
        entries[name.lstrip("*")] = digest.lower()
    expected = entries.get(archive.name)
    if expected is None or hashlib.sha256(archive.read_bytes()).hexdigest() != expected:
        raise RuntimeError(f"SHA256SUMS verification failed: {archive.name}")


def smoke(binary, expected_version=None):
    with tempfile.TemporaryDirectory(prefix="alphacode-clean-") as scratch:
        root = Path(scratch)
        env = {key: value for key, value in os.environ.items()
               if not key.startswith(("ALPHACODE_", "ANTHROPIC_", "OPENAI_", "OPENROUTER_", "GEMINI_"))}
        home = root / "home"
        home.mkdir()
        runtime = root / "runtime"
        runtime.mkdir()
        env.update(HOME=str(home), USERPROFILE=str(home), ALPHACODE_HOME=str(home / ".alphacode"),
                   XDG_CONFIG_HOME=str(home / ".config"), XDG_DATA_HOME=str(home / ".local/share"),
                   APPDATA=str(home / "AppData/Roaming"), LOCALAPPDATA=str(home / "AppData/Local"),
                   ALPHACODE_RUNTIME_DIR=str(runtime), ALPHACODE_GATEWAY_ENABLED="0",
                   ALPHACODE_NON_INTERACTIVE="1", ALPHACODE_DEBUG_CONTROL="1")
        common = [str(binary), "--no-update", "--no-selfdev", "--provider", "auto"]

        def run(*args):
            return subprocess.run(common + list(args), cwd=root, env=env,
                                  capture_output=True, text=True, timeout=150, check=True)

        version = run("--version").stdout.strip()
        print(version, flush=True)
        if expected_version and not re.search(r"(?<![0-9.])v?" + re.escape(expected_version.lstrip("v")) + r"(?![0-9.])", version):
            raise RuntimeError(f"Wrong packaged version: {version!r}; expected {expected_version}")
        clients = []
        metadata = None
        try:
            # Keep stdin open: this is the real client spawner, not `serve`.
            owner = subprocess.Popen(common + ["server", "keepalive"], cwd=root, env=env,
                                     stdin=subprocess.PIPE, stdout=open(root / "owner-ready.log", "w"),
                                     stderr=open(root / "owner.log", "w"))
            clients.append(owner)

            def spawned():
                if owner.poll() is not None:
                    raise RuntimeError((root / "owner.log").read_text())
                return bool(list(runtime.rglob("*.server.json")))

            wait_for(spawned, 130, "client-spawned server readiness")
            metadata = list(runtime.rglob("*.server.json"))[0]
            info = json.loads(metadata.read_text())
            assert info["owner_pid"] == owner.pid, info
            assert info["scope"] == "temporary", info

            def connected():
                try:
                    run("debug", "sessions")
                    return True
                except subprocess.CalledProcessError:
                    return False

            wait_for(connected, 30, "connect and execute sessions command")
            wait_for(lambda: '"status":"connected"' in (root / "owner-ready.log").read_text(),
                     30, "owner persistent client connection")
            replacement = subprocess.Popen(common + ["server", "keepalive"], cwd=root, env=env,
                                           stdin=subprocess.PIPE, stdout=open(root / "replacement-ready.log", "w"),
                                           stderr=open(root / "replacement.log", "w"))
            clients.append(replacement)
            wait_for(lambda: '"status":"connected"' in (root / "replacement-ready.log").read_text(),
                     30, "replacement persistent client connection")
            assert replacement.poll() is None
            owner.stdin.close()
            owner.wait(timeout=10)
            # Cover the 10-second monitor interval plus the 10-second grace.
            time.sleep(25)
            assert metadata.exists(), "Server killed while another client was attached"
            assert json.loads(metadata.read_text())["pid"] == info["pid"], "Unexpected daemon replacement"
            run("debug", "sessions")
            replacement.stdin.close()
            replacement.wait(timeout=10)
            wait_for(lambda: not metadata.exists(), 30, "server exits after owner and other clients exit")
            try:
                run("debug", "sessions")
            except subprocess.CalledProcessError:
                pass
            else:
                raise RuntimeError("Server still accepted a command after owner cleanup")
            print("PASS: clean spawn, readiness, connection, command, shared lifetime, owner cleanup", flush=True)
        finally:
            for client in clients:
                if client.poll() is None:
                    client.kill()
                    client.wait(timeout=10)
            if metadata is not None and metadata.exists():
                # Clean up only the isolated server selected by this test.
                try:
                    run("server", "stop", "--force")
                except (subprocess.SubprocessError, OSError):
                    pass
            for log in root.glob("*.log"):
                print(log.read_text(errors="replace"), flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("binary", type=Path)
    parser.add_argument("--expected-version")
    parser.add_argument("--archive", type=Path)
    parser.add_argument("--sha256sums", type=Path)
    args = parser.parse_args()
    if bool(args.archive) != bool(args.sha256sums):
        parser.error("--archive and --sha256sums must be supplied together")
    if args.archive:
        verify_checksum(args.archive, args.sha256sums)
    smoke(args.binary.resolve(), args.expected_version)
