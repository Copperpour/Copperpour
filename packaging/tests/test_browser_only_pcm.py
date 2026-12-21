"""Browser-only packages retain server entrypoints, stamp PCM versions, and reject retired flags."""
import json
import shutil
import subprocess
import tempfile
import unittest
import zipfile
from pathlib import Path

from test_merge_pcm import MAGIC, PACKAGING, platform_zip, run_merge, validate_pcm


class BrowserOnlyPackages(unittest.TestCase):
    def test_merge_accepts_server_only_linux_packages(self):
        with tempfile.TemporaryDirectory() as scratch:
            directory = Path(scratch)
            zips = [platform_zip(directory, p) for p in ("linux", "linux-aarch64")]
            result, merged = run_merge(directory, zips)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(validate_pcm.validate_zip(merged), [])
            with zipfile.ZipFile(merged) as archive:
                self.assertFalse(any("schematic-viewer" in n for n in archive.namelist()))
                self.assertEqual(
                    validate_pcm.identify_elf_arch(archive.read("plugins/bin-linux-x86_64/copperpour")),
                    "x86_64",
                )
                self.assertEqual(
                    validate_pcm.identify_elf_arch(archive.read("plugins/bin-linux-aarch64/copperpour")),
                    "aarch64",
                )

    @unittest.skipUnless(shutil.which("bash") and shutil.which("zip"), "needs bash and zip")
    def test_bash_builder_stages_only_server_stamps_pcm_version_and_refuses_retired_flag(self):
        with tempfile.TemporaryDirectory() as scratch:
            directory = Path(scratch)
            binary = directory / "copperpour"
            binary.write_bytes(MAGIC["linux"])
            output = directory / "output"
            command = ["bash", str(PACKAGING / "build-pcm.sh"), "--version", "0.22.0",
                       "--binary", str(binary), "--platform", "linux", "--out", str(output)]
            refused = subprocess.run(command + ["--viewer", str(binary)], capture_output=True, text=True)
            self.assertEqual(refused.returncode, 2)
            self.assertIn("--viewer was retired", refused.stderr)
            self.assertFalse(output.exists())
            bad_ver = subprocess.run(
                ["bash", str(PACKAGING / "build-pcm.sh"), "--version", "0.22.0-rc1",
                 "--binary", str(binary), "--platform", "linux", "--out", str(output)],
                capture_output=True, text=True,
            )
            self.assertNotEqual(bad_ver.returncode, 0)
            self.assertIn("must be numeric major.minor.patch", bad_ver.stderr)
            self.assertFalse(output.exists())
            built = subprocess.run(command, capture_output=True, text=True)
            self.assertEqual(built.returncode, 0, built.stderr)
            archive_path = output / "copperpour-pcm-v0.22.0-linux.zip"
            self.assertEqual(validate_pcm.validate_zip(archive_path), [])
            with zipfile.ZipFile(archive_path) as archive:
                binaries = [n for n in archive.namelist() if n.startswith("plugins/bin/") and not n.endswith("/")]
                self.assertEqual(binaries, ["plugins/bin/copperpour"])
                meta = json.loads(archive.read("metadata.json"))
                self.assertEqual(meta["versions"][0]["version"], "0.22.1")
                self.assertEqual(meta["versions"][0]["platforms"], ["linux"])
                manifest = json.loads(archive.read("plugins/plugin.json"))
                self.assertEqual(manifest["runtime"]["type"], "python")
                self.assertEqual(manifest["actions"][0]["entrypoint"], "settings_launcher.py")

            mac_bin = directory / "copperpour-mac"
            mac_bin.write_bytes(MAGIC["macos"])
            mac_built = subprocess.run(
                ["bash", str(PACKAGING / "build-pcm.sh"), "--version", "0.22.0",
                 "--binary", str(mac_bin), "--platform", "macos", "--out", str(output)],
                capture_output=True, text=True,
            )
            self.assertEqual(mac_built.returncode, 0, mac_built.stderr)
            mac_archive = output / "copperpour-pcm-v0.22.0-macos.zip"
            self.assertEqual(validate_pcm.validate_zip(mac_archive), [])
            with zipfile.ZipFile(mac_archive) as archive:
                meta = json.loads(archive.read("metadata.json"))
                self.assertEqual(meta["versions"][0]["version"], "0.22.2")
                self.assertEqual(meta["versions"][0]["platforms"], ["macos"])

    @unittest.skipUnless(shutil.which("pwsh"), "needs PowerShell")
    def test_powershell_builder_stages_only_server_stamps_pcm_version_and_refuses_retired_flag(self):
        with tempfile.TemporaryDirectory() as scratch:
            directory = Path(scratch)
            binary = directory / "copperpour.exe"
            binary.write_bytes(MAGIC["windows"])
            output = directory / "output"
            command = ["pwsh", "-NoProfile", "-File", str(PACKAGING / "build-pcm.ps1"),
                       "-Version", "0.22.0", "-BinaryPath", str(binary), "-OutDir", str(output)]
            refused = subprocess.run(command + ["-ViewerPath", str(binary)], capture_output=True, text=True)
            self.assertNotEqual(refused.returncode, 0)
            self.assertIn("-ViewerPath was retired", refused.stderr)
            self.assertFalse(output.exists())
            bad_ver = subprocess.run(
                ["pwsh", "-NoProfile", "-File", str(PACKAGING / "build-pcm.ps1"),
                 "-Version", "0.22.0-rc1", "-BinaryPath", str(binary), "-OutDir", str(output)],
                capture_output=True, text=True,
            )
            self.assertNotEqual(bad_ver.returncode, 0)
            self.assertFalse(output.exists())
            built = subprocess.run(command, capture_output=True, text=True)
            self.assertEqual(built.returncode, 0, built.stderr)
            archive_path = output / "copperpour-pcm-v0.22.0-windows.zip"
            self.assertEqual(validate_pcm.validate_zip(archive_path), [])
            with zipfile.ZipFile(archive_path) as archive:
                binaries = [n for n in archive.namelist() if n.startswith("plugins/bin/") and not n.endswith("/")]
                self.assertEqual(binaries, ["plugins/bin/copperpour.exe"])
                meta = json.loads(archive.read("metadata.json"))
                self.assertEqual(meta["versions"][0]["version"], "0.22.3")
                self.assertEqual(meta["versions"][0]["platforms"], ["windows"])
