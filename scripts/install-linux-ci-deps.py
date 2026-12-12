#!/usr/bin/env python3
"""Install CI's Ubuntu packages without refreshing unrelated vendor feeds."""

from pathlib import Path
import subprocess


def install() -> None:
    sources = next(
        (path for path in (
            Path("/etc/apt/sources.list.d/ubuntu.sources"),
            Path("/etc/apt/sources.list"),
        ) if path.is_file()),
        None,
    )
    if sources is None:
        raise RuntimeError("No Ubuntu package source list found on this runner")
    # GitHub images also configure Microsoft and other vendor feeds. An
    # expired vendor signing key must not block Ubuntu's libxkbcommon-dev.
    # Keep signature verification enabled and select only the distro sources.
    apt = [
        "sudo", "apt-get",
        "-o", f"Dir::Etc::sourcelist={sources.as_posix()}",
        "-o", "Dir::Etc::sourceparts=-",
        "-o", "APT::Get::List-Cleanup=0",
    ]
    subprocess.run([*apt, "update"], check=True)
    subprocess.run(
        [*apt, "install", "-y", "--no-install-recommends", "libxkbcommon-dev"],
        check=True,
    )


if __name__ == "__main__":
    install()
