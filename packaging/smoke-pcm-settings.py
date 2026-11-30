#!/usr/bin/env python3
"""Smoke-test a native PCM archive using an isolated upgrade directory.

Run on the archive's target OS. Simulates PCM's file retention rule, then runs
the installed settings action's command and exercises the loopback page. A
live PCB Editor check separately verifies the KiCad action and upgrade UI.
"""

import json
import os
import queue
import re
import subprocess
import sys
import tempfile
import threading
import urllib.request
import zipfile
from pathlib import Path


def install(zip_path, root):
    with zipfile.ZipFile(zip_path) as archive:
        metadata = json.loads(archive.read("metadata.json"))
        package = metadata["identifier"].replace(".", "_")
        plugin_dir = root / "plugins" / package
        plugin_dir.mkdir(parents=True)
        settings = plugin_dir / "settings.json"
        legacy = {
            "transport": "stdio",
            "ipc_socket_path": "saved value",
            "future": {"keep": [1, 2]},
            "issue_reporting": {"capture": False, "future": True},
        }
        settings.write_text(json.dumps(legacy), encoding="utf-8")
        rules = metadata["keep_on_update"] + metadata["versions"][0].get("keep_on_update", [])

        # KiCad 10 matches a path relative to 3rdparty, with the leading slash.
        if not any(re.search(rule, "/" + settings.relative_to(root).as_posix()) for rule in rules):
            settings.unlink()
        for entry in archive.infolist():
            if not entry.filename.startswith("plugins/") or entry.is_dir():
                continue
            path = plugin_dir / entry.filename.removeprefix("plugins/")
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(archive.read(entry))
            if os.name != "nt":
                path.chmod((entry.external_attr >> 16) & 0o777)

    return settings, legacy


def exercise_page(settings, legacy, root):
    manifest = json.loads(settings.with_name("plugin.json").read_bytes())
    action, = [action for action in manifest["actions"] if action["identifier"] == "settings"]
    entrypoint = settings.parent / action["entrypoint"]
    launcher = settings.parent / "bin" / ("copperpour.exe" if os.name == "nt" else "copperpour")
    version = subprocess.run([str(launcher), "--version"], capture_output=True,
                             text=True, check=True, timeout=10)
    assert version.stdout.startswith("copperpour "), version.stdout
    runtime_type = manifest.get("runtime", {}).get("type")
    if runtime_type == "python":
        cmd = [sys.executable, str(entrypoint), *action.get("args", []), "--no-browser"]
    else:
        cmd = [str(entrypoint), *action.get("args", []), "--no-browser"]
    with subprocess.Popen(
        cmd,
        cwd=settings.parent,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        text=True,
        env={**os.environ, "COPPERPOUR_STATE_DIR": str(root / "state")},
    ) as process:
        urls = queue.Queue()
        threading.Thread(target=lambda: urls.put(process.stdout.readline()), daemon=True).start()
        try:
            address, token = urls.get(timeout=15).strip().split("#", 1)
            assert address.startswith("http://127.0.0.1:"), address
            opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))

            def request(method, path, body=None):
                data = None if body is None else json.dumps(body).encode()
                req = urllib.request.Request(
                    address + path, data=data, method=method,
                    headers={"X-Settings-Token": token, "Content-Type": "application/json"},
                )
                with opener.open(req, timeout=5) as response:
                    return response.read()

            assert b"Copperpour Settings" in request("GET", "")
            snapshot = json.loads(request("GET", "settings"))
            assert snapshot["fields"]["ipc_address"] == legacy["ipc_socket_path"]
            changes = {"native_specctra_bridge": True, "issue_reporting.automatic": True}
            request("PUT", "settings", {"revision": snapshot["revision"], "fields": changes})
            legacy["native_specctra_bridge"] = True
            legacy["issue_reporting"]["automatic"] = True
            assert json.loads(settings.read_text(encoding="utf-8")) == legacy
            request("DELETE", "settings")
            assert process.wait(timeout=5) == 0
        finally:
            if process.poll() is None:
                if os.name == "nt":
                    subprocess.run(
                        ["taskkill", "/F", "/T", "/PID", str(process.pid)],
                        stdin=subprocess.DEVNULL,
                        stdout=subprocess.DEVNULL,
                        stderr=subprocess.DEVNULL,
                        check=False,
                    )
                else:
                    process.kill()


if __name__ == "__main__":
    archive = Path(sys.argv[1]).resolve()
    with tempfile.TemporaryDirectory(prefix="copperpour-pcm-settings-") as directory:
        workspace = Path(directory)
        settings, legacy = install(archive, workspace)
        exercise_page(settings, legacy, workspace)
    print(f"OK: {archive.name} retained, loaded, and saved PCM settings")
