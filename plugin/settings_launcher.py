#!/usr/bin/env python3
"""KiCad IPC plugin entrypoint that launches Copperpour Settings.

Dispatches to the native Copperpour binary inside the PCM plugin directory across
per-OS zips (including dual-arch Linux) and existing 3-OS installs.
"""

from __future__ import annotations

import os
import platform
import subprocess
import sys
from pathlib import Path


def resolve_binary(plugin_dir: Path) -> Path:
    """Return the native Copperpour binary for the current OS and architecture."""
    if sys.platform == "win32":
        candidates = [plugin_dir / "bin" / "copperpour.exe"]
    elif sys.platform == "darwin":
        candidates = [
            plugin_dir / "bin-macos" / "copperpour",
            plugin_dir / "bin" / "copperpour",
        ]
    elif sys.platform.startswith("linux"):
        machine = platform.machine().lower()
        candidates = []
        if machine in ("x86_64", "amd64"):
            candidates.append(plugin_dir / "bin-linux-x86_64" / "copperpour")
        elif machine in ("aarch64", "arm64"):
            candidates.append(plugin_dir / "bin-linux-aarch64" / "copperpour")
        candidates.append(plugin_dir / "bin" / "copperpour")
    else:
        raise RuntimeError(f"Unsupported platform for Copperpour Settings: {sys.platform}")

    for candidate in candidates:
        if candidate.is_file():
            return candidate
    searched = ", ".join(str(path) for path in candidates)
    raise FileNotFoundError(f"Copperpour executable not found (checked: {searched})")


def main(argv: list[str] | None = None) -> int:
    args = sys.argv[1:] if argv is None else argv
    plugin_dir = Path(__file__).resolve().parent
    try:
        binary = resolve_binary(plugin_dir)
    except (FileNotFoundError, RuntimeError) as error:
        print(f"copperpour: {error}", file=sys.stderr)
        return 1

    cmd = [str(binary), "settings", *args]
    if sys.platform != "win32":
        os.execv(str(binary), cmd)
    creationflags = getattr(subprocess, "CREATE_NO_WINDOW", 0)
    # Pass explicit stdio streams so CPython sets STARTF_USESTDHANDLES on
    # Windows; otherwise CREATE_NO_WINDOW detaches into a new invisible console
    # and drops redirected stdout pipes.
    return subprocess.run(
        cmd,
        check=False,
        stdin=subprocess.DEVNULL if sys.stdin is None else sys.stdin,
        stdout=subprocess.DEVNULL if sys.stdout is None else sys.stdout,
        stderr=subprocess.DEVNULL if sys.stderr is None else sys.stderr,
        creationflags=creationflags,
    ).returncode


if __name__ == "__main__":
    raise SystemExit(main())
