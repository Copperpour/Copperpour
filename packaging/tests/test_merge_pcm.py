"""Tests for per-OS PCM packaging and the dual-arch Linux merge (#1712):
merge-pcm.py, validate-pcm.py, pcm-submission-metadata.py, and pcm-launcher.sh.

Run: python -m unittest discover -s packaging/tests -v  (needs jsonschema; the
launcher tests need a POSIX sh)
"""

import importlib.util
import io
import json
import os
import random
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest
import unittest.mock
import zipfile
from pathlib import Path

PACKAGING = Path(__file__).resolve().parent.parent
REPO = PACKAGING.parent


def load(name: str, file: str):
    spec = importlib.util.spec_from_file_location(name, PACKAGING / file)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


validate_pcm = load("validate_pcm", "validate-pcm.py")
merge_pcm = load("merge_pcm", "merge-pcm.py")
submission = load("pcm_submission_metadata", "pcm-submission-metadata.py")


def elf64(machine: int) -> bytes:
    """Minimal 20-byte ELF64 little-endian header with the requested e_machine."""
    return b"\x7fELF\x02\x01\x01" + b"\x00" * 9 + struct.pack("<HH", 3, machine)


MAGIC = {
    "linux": elf64(62),           # EM_X86_64
    "linux-x86_64": elf64(62),    # EM_X86_64
    "linux-aarch64": elf64(183),  # EM_AARCH64
    "macos": b"\xcf\xfa\xed\xfe",
    "windows": b"MZ\x90\x00",
}
EXE = {"linux": "", "linux-aarch64": "", "macos": "", "windows": ".exe"}
PCM_OFFSETS = {"linux": 1, "macos": 2, "windows": 3}

# Restated layout promise for the dual-arch Linux PCM zip (#1712).
DUAL_ARCH_LINUX_BINARIES = {
    "plugins/bin-linux-x86_64/copperpour": "x86_64",
    "plugins/bin-linux-aarch64/copperpour": "aarch64",
}


def expected_pcm_version(release_version: str, platform: str) -> str:
    major, minor, patch = (int(part) for part in release_version.split("."))
    return f"{major}.{minor}.{patch * 10 + PCM_OFFSETS[platform]}"


def settle(meta: dict, others: int) -> bytes:
    total = others
    for _ in range(8):
        meta["versions"][0]["install_size"] = total
        blob = (json.dumps(meta, indent=2) + "\n").encode()
        if others + len(blob) == total:
            return blob
        total = others + len(blob)
    raise AssertionError("install_size did not settle")


def platform_zip(
    directory: Path,
    platform: str,
    version: str = "0.0.0",
    *,
    change=None,
    include_viewer: bool = False,
) -> Path:
    """Build one single-binary per-OS zip (platform: linux, linux-aarch64, macos, windows)."""
    pcm_platform = "linux" if platform == "linux-aarch64" else platform
    files = {
        f"plugins/{name}": (REPO / "plugin" / name).read_bytes()
        for name in ("__init__.py", "settings_launcher.py", "native_bridge.py", "requirements.txt")
    }
    icon = (PACKAGING / "resources" / "icon.png").read_bytes()
    files["plugins/resources/icon.png"] = icon
    files["resources/icon.png"] = icon
    plugin = json.loads((REPO / "plugin" / "plugin.json").read_text(encoding="utf-8"))
    files["plugins/plugin.json"] = json.dumps(plugin, indent=2).encode()
    binaries = ("copperpour", "schematic-viewer") if include_viewer else ("copperpour",)
    for name in binaries:
        files[f"plugins/bin/{name}{EXE[platform]}"] = MAGIC[platform] + name.encode()

    meta = json.loads((PACKAGING / "metadata.json").read_text(encoding="utf-8"))
    meta["versions"] = [meta["versions"][0]]
    meta["versions"][0]["version"] = expected_pcm_version(version, pcm_platform)
    meta["versions"][0]["platforms"] = [pcm_platform]
    if change:
        change(meta, files)
    blob = settle(meta, sum(len(b) for b in files.values()))

    path = directory / f"copperpour-pcm-v{version}-{platform}.zip"
    with zipfile.ZipFile(path, "w") as z:
        z.writestr("metadata.json", blob)
        for name, data in files.items():
            info = zipfile.ZipInfo(name)
            if pcm_platform == "windows":
                info.create_system = 0  # Compress-Archive records no Unix mode
            else:
                info.create_system = 3  # zip on Linux and macOS keeps it
                info.external_attr = (0o100755 if "/bin/" in name else 0o100644) << 16
            z.writestr(info, data)
    return path


def run_merge(directory: Path, zips: list[Path], version: str = "0.0.0"):
    out = directory / "out"
    result = subprocess.run(
        [sys.executable, str(PACKAGING / "merge-pcm.py"), "--version", version,
         "--out", str(out), *map(str, zips)],
        capture_output=True, text=True,
    )
    return result, out / f"copperpour-pcm-v{version}-linux.zip"


def rewrite(src: Path, dst: Path, edit) -> Path:
    """Copy a zip, letting `edit(name, info, data)` change or drop (None) entries."""
    with zipfile.ZipFile(src) as zin, zipfile.ZipFile(dst, "w") as zout:
        for info in zin.infolist():
            changed = edit(info.filename, info, zin.read(info))
            if changed is not None:
                zout.writestr(*changed)
    return dst


class Merge(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        self.zips = [platform_zip(self.tmp, p) for p in ("linux", "linux-aarch64")]

    def merged(self, zips=None, version: str = "0.0.0") -> Path:
        result, path = run_merge(self.tmp, self.zips if zips is None else zips, version=version)
        self.assertEqual(result.returncode, 0, result.stderr)
        return path

    def test_merged_linux_zip_lays_out_both_architectures(self):
        zips = [platform_zip(self.tmp, p, version="0.22.0") for p in ("linux", "linux-aarch64")]
        path = self.merged(zips=zips, version="0.22.0")
        self.assertEqual(path.name, "copperpour-pcm-v0.22.0-linux.zip")
        self.assertEqual(validate_pcm.validate_zip(path), [])
        with zipfile.ZipFile(path) as z:
            infos = {i.filename: i for i in z.infolist()}
            meta = json.loads(z.read("metadata.json"))
            for name, arch in DUAL_ARCH_LINUX_BINARIES.items():
                self.assertEqual(validate_pcm.identify_elf_arch(z.read(name)), arch, name)
            self.assertEqual(
                z.read("plugins/bin/copperpour"),
                (PACKAGING / "pcm-launcher.sh").read_bytes(),
            )
            entry = json.loads(z.read("plugins/plugin.json"))["actions"][0]["entrypoint"]
            self.assertEqual(
                z.read("plugins/requirements.txt"),
                (REPO / "plugin" / "requirements.txt").read_bytes(),
            )
            unzipped = sum(i.file_size for i in infos.values())
        self.assertEqual(entry, "settings_launcher.py")
        self.assertEqual(meta["versions"][0]["version"], "0.22.1")
        self.assertEqual(meta["versions"][0]["platforms"], ["linux"])
        self.assertEqual(len(meta["versions"]), 1)
        self.assertEqual(meta["versions"][0]["install_size"], unzipped)
        for name in (
            "plugins/bin/copperpour",
            "plugins/bin-linux-x86_64/copperpour",
            "plugins/bin-linux-aarch64/copperpour",
        ):
            self.assertEqual(infos[name].create_system, 3, name)
            self.assertEqual((infos[name].external_attr >> 16) & 0o777, 0o755, name)

    def test_merge_is_reproducible_regardless_of_argument_order(self):
        first = self.merged().read_bytes()
        second = self.merged(zips=list(reversed(self.zips))).read_bytes()
        self.assertEqual(second, first)

    def test_missing_architecture_is_refused(self):
        result, path = run_merge(self.tmp, self.zips[:1])
        self.assertEqual(result.returncode, 1)
        self.assertIn("one each for", result.stderr)
        self.assertFalse(path.exists())

    def test_duplicate_architecture_is_refused(self):
        other = self.tmp / "again"
        other.mkdir()
        result, _ = run_merge(self.tmp, [self.zips[0], platform_zip(other, "linux")])
        self.assertEqual(result.returncode, 1)
        self.assertIn("a second linux-x86_64 package", result.stderr)

        result, _ = run_merge(self.tmp, [self.zips[1], platform_zip(other, "linux-aarch64")])
        self.assertEqual(result.returncode, 1)
        self.assertIn("a second linux-aarch64 package", result.stderr)

    def test_non_linux_zip_is_refused(self):
        mac = platform_zip(self.tmp, "macos")
        result, _ = run_merge(self.tmp, [self.zips[0], mac])
        self.assertEqual(result.returncode, 1)
        self.assertIn("not ['linux']", result.stderr)

    def test_other_version_is_refused(self):
        result, _ = run_merge(self.tmp, self.zips, version="0.0.1")
        self.assertEqual(result.returncode, 1)
        self.assertIn("is not '0.0.11'", result.stderr)

    def test_differing_plugin_file_is_refused(self):
        def change(meta, files):
            files["plugins/__init__.py"] += b"# built from another commit\n"
        self.zips[1] = platform_zip(self.tmp, "linux-aarch64", change=change)
        result, _ = run_merge(self.tmp, self.zips)
        self.assertEqual(result.returncode, 1)
        self.assertIn("plugins/__init__.py", result.stderr)

    def test_differing_metadata_is_refused(self):
        def change(meta, files):
            meta["versions"][0]["kicad_version_max"] = "10.0"
        self.zips[1] = platform_zip(self.tmp, "linux-aarch64", change=change)
        result, _ = run_merge(self.tmp, self.zips)
        self.assertEqual(result.returncode, 1)
        self.assertIn("metadata differs", result.stderr)

    def test_input_with_wrong_install_size_is_refused(self):
        # The merge recomputes install_size, so only the input gate sees this.
        path = self.zips[1]
        def edit(name, info, data):
            if name == "metadata.json":
                meta = json.loads(data)
                meta["versions"][0]["install_size"] -= 1475
                return info, json.dumps(meta, indent=2).encode()
            return info, data
        self.zips[1] = rewrite(path, self.tmp / "short-arm64.zip", edit)
        result, merged = run_merge(self.tmp, self.zips)
        self.assertEqual(result.returncode, 1)
        self.assertIn("short-arm64.zip: version 0.0.1 declares install_size", result.stderr)
        self.assertFalse(merged.exists())

    def test_merged_zip_over_the_cap_is_not_written(self):
        # Each input is under the cap, the merged zip is not: only the output
        # gate sees this. Incompressible servers make the merged zip the largest.
        def change(meta, files):
            files["plugins/bin/copperpour"] += random.Random(
                len(files["plugins/bin/copperpour"]) + files["plugins/bin/copperpour"][18]
            ).randbytes(65536)
        self.zips = [platform_zip(self.tmp, p, change=change) for p in ("linux", "linux-aarch64")]
        cap = max(z.stat().st_size for z in self.zips) + 1
        saved = merge_pcm.validate_pcm.MAX_DOWNLOAD_SIZE
        merge_pcm.validate_pcm.MAX_DOWNLOAD_SIZE = cap
        self.addCleanup(setattr, merge_pcm.validate_pcm, "MAX_DOWNLOAD_SIZE", saved)
        out = self.tmp / "out"
        argv = ["merge-pcm.py", "--version", "0.0.0", "--out", str(out), *map(str, self.zips)]
        with unittest.mock.patch.object(sys, "argv", argv), \
                unittest.mock.patch("sys.stderr", new_callable=io.StringIO) as err:
            self.assertEqual(merge_pcm.main(), 1)
        self.assertIn("bytes; KiCad's addon repository stops downloading", err.getvalue())
        self.assertEqual(list(out.iterdir()), [])

    def test_invalid_input_zip_is_refused(self):
        # A Windows binary in the Linux package: the input gate runs first.
        def change(meta, files):
            files["plugins/bin/copperpour"] = MAGIC["windows"]
        self.zips[0] = platform_zip(self.tmp, "linux", change=change)
        result, _ = run_merge(self.tmp, self.zips)
        self.assertEqual(result.returncode, 1)
        self.assertIn("is a windows executable", result.stderr)

    def test_unrecognized_elf_arch_is_refused(self):
        def change(meta, files):
            files["plugins/bin/copperpour"] = elf64(243)  # RISC-V
        self.zips[1] = platform_zip(self.tmp, "linux-aarch64", change=change)
        result, _ = run_merge(self.tmp, self.zips)
        self.assertEqual(result.returncode, 1)
        self.assertIn("not a recognized Linux x86_64 or aarch64 ELF binary", result.stderr)

    def test_already_merged_dual_arch_zip_is_refused(self):
        merged = self.merged()
        result, _ = run_merge(self.tmp, [merged, self.zips[1]])
        self.assertEqual(result.returncode, 1)
        self.assertIn("is already a multi-directory package", result.stderr)


class SinglePlatformValidation(unittest.TestCase):
    """validate-pcm.py on single-binary per-OS zips."""

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)

    def test_each_platform_passes(self):
        for platform in ("linux", "linux-aarch64", "macos", "windows"):
            path = platform_zip(self.tmp, platform)
            self.assertEqual(validate_pcm.validate_zip(path), [], platform)

    def test_wrong_platform_binary_fails(self):
        def change(meta, files):
            files["plugins/bin/schematic-viewer"] = MAGIC["windows"]
        errs = validate_pcm.validate_zip(
            platform_zip(self.tmp, "linux", change=change, include_viewer=True)
        )
        self.assertEqual(len(errs), 1, errs)
        self.assertIn("plugins/bin/schematic-viewer is a windows executable", errs[0])

    def test_server_without_exec_bit_fails(self):
        path = platform_zip(self.tmp, "macos")
        def edit(name, info, data):
            if name == "plugins/bin/copperpour":
                info.external_attr = 0o100644 << 16
            return info, data
        errs = validate_pcm.validate_zip(rewrite(path, self.tmp / "edited.zip", edit))
        self.assertEqual(len(errs), 1, errs)
        self.assertIn("plugins/bin/copperpour is not stored executable", errs[0])

    def test_other_platforms_directory_fails(self):
        def change(meta, files):
            files["plugins/bin-macos/copperpour"] = MAGIC["macos"]
        errs = validate_pcm.validate_zip(platform_zip(self.tmp, "linux", change=change))
        self.assertEqual(len(errs), 1, errs)
        self.assertIn("plugins/bin-macos/copperpour is not in a binary directory", errs[0])

    def test_missing_server_fails(self):
        def change(meta, files):
            del files["plugins/bin/copperpour.exe"]
            files["plugins/bin/copperpour-extra.exe"] = MAGIC["windows"]
        errs = validate_pcm.validate_zip(platform_zip(self.tmp, "windows", change=change))
        self.assertTrue(
            any("declares windows but has no plugins/bin/copperpour.exe" in e for e in errs), errs
        )

    def test_multi_os_platforms_in_zip_fails(self):
        def change(meta, files):
            meta["versions"][0]["platforms"] = ["linux", "macos"]
        errs = validate_pcm.validate_zip(platform_zip(self.tmp, "linux", change=change))
        self.assertTrue(any("must declare a single platform" in e for e in errs), errs)

    def test_missing_platforms_in_zip_fails(self):
        def change(meta, files):
            meta["versions"][0].pop("platforms")
        errs = validate_pcm.validate_zip(platform_zip(self.tmp, "linux", change=change))
        self.assertTrue(any("declares no 'platforms'" in e for e in errs), errs)

    def test_multiple_version_entries_in_zip_fails(self):
        def change(meta, files):
            second = json.loads(json.dumps(meta["versions"][0]))
            second["version"] = "0.0.2"
            second["platforms"] = ["macos"]
            meta["versions"].append(second)
        errs = validate_pcm.validate_zip(platform_zip(self.tmp, "linux", change=change))
        self.assertTrue(any("must contain exactly one version entry" in e for e in errs), errs)


class DualArchLinuxValidation(unittest.TestCase):
    """validate-pcm.py on a dual-arch Linux zip that something changed afterwards."""

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        zips = [platform_zip(self.tmp, p) for p in ("linux", "linux-aarch64")]
        result, self.path = run_merge(self.tmp, zips)
        self.assertEqual(result.returncode, 0, result.stderr)

    def errors_after(self, edit) -> list[str]:
        """Errors for the dual-arch zip with `edit` applied and install_size re-settled."""
        edited = rewrite(self.path, self.tmp / "edited.zip", edit)
        with zipfile.ZipFile(edited) as z:
            meta = json.loads(z.read("metadata.json"))
            others = sum(i.file_size for i in z.infolist() if i.filename != "metadata.json")
        blob = settle(meta, others)
        final = rewrite(edited, self.tmp / "final.zip",
                        lambda n, i, d: (i, blob if n == "metadata.json" else d))
        return validate_pcm.validate_zip(final)

    def test_unchanged_merge_passes(self):
        self.assertEqual(self.errors_after(lambda n, i, d: (i, d)), [])

    def test_swapped_x86_64_and_aarch64_binaries_fail(self):
        def put_arm_in_x86(name, info, data):
            if name == "plugins/bin-linux-x86_64/copperpour":
                return info, MAGIC["linux-aarch64"]
            return info, data
        errs = self.errors_after(put_arm_in_x86)
        self.assertEqual(len(errs), 1, errs)
        self.assertIn("bin-linux-x86_64/copperpour is a aarch64 ELF executable, expected x86_64", errs[0])

        def put_x86_in_arm(name, info, data):
            if name == "plugins/bin-linux-aarch64/copperpour":
                return info, MAGIC["linux-x86_64"]
            return info, data
        errs = self.errors_after(put_x86_in_arm)
        self.assertEqual(len(errs), 1, errs)
        self.assertIn("bin-linux-aarch64/copperpour is a x86_64 ELF executable, expected aarch64", errs[0])

    def test_non_linux_binary_in_linux_arch_dir_fails(self):
        def edit(name, info, data):
            if name == "plugins/bin-linux-x86_64/copperpour":
                return info, MAGIC["macos"]
            return info, data
        errs = self.errors_after(edit)
        self.assertEqual(len(errs), 1, errs)
        self.assertIn("bin-linux-x86_64/copperpour is a macos executable", errs[0])

    def test_unrecognized_elf_arch_in_linux_arch_dir_fails(self):
        def edit(name, info, data):
            if name == "plugins/bin-linux-aarch64/copperpour":
                return info, elf64(243)  # RISC-V
            return info, data
        errs = self.errors_after(edit)
        self.assertEqual(len(errs), 1, errs)
        self.assertIn("is an unrecognized ELF architecture, expected aarch64", errs[0])

    def test_missing_arch_server_fails(self):
        for missing in (
            "plugins/bin-linux-x86_64/copperpour",
            "plugins/bin-linux-aarch64/copperpour",
        ):
            with self.subTest(missing=missing):
                errs = self.errors_after(
                    lambda n, i, d, m=missing: None if n == m else (i, d)
                )
                self.assertEqual(len(errs), 1, errs)
                self.assertIn(f"dual-arch Linux package has no {missing}", errs[0])

    def test_binary_without_exec_bit_fails(self):
        for target in (
            "plugins/bin-linux-x86_64/copperpour",
            "plugins/bin-linux-aarch64/copperpour",
        ):
            with self.subTest(target=target):
                def edit(name, info, data, t=target):
                    if name == t:
                        info.external_attr = 0o100644 << 16
                    return info, data
                errs = self.errors_after(edit)
                self.assertEqual(len(errs), 1, errs)
                self.assertIn(f"{target} is not stored executable", errs[0])

    def test_launcher_without_exec_bit_fails(self):
        def edit(name, info, data):
            if name == "plugins/bin/copperpour":
                info.create_system = 0  # what a zip made on Windows records
            return info, data
        errs = self.errors_after(edit)
        self.assertEqual(len(errs), 1, errs)
        self.assertIn("plugins/bin/copperpour is not stored executable", errs[0])

    def test_launcher_that_is_not_a_script_fails(self):
        def edit(name, info, data):
            return (info, MAGIC["linux"]) if name == "plugins/bin/copperpour" else (info, data)
        errs = self.errors_after(edit)
        self.assertEqual(len(errs), 1, errs)
        self.assertIn("is not the POSIX launcher", errs[0])

    def test_missing_launcher_fails(self):
        errs = self.errors_after(
            lambda n, i, d: None if n == "plugins/bin/copperpour" else (i, d))
        self.assertTrue(any("has no plugins/bin/copperpour" in e for e in errs), errs)

    def test_nested_file_in_a_binary_directory_fails(self):
        def edit(name, info, data):
            if name == "plugins/bin-linux-aarch64/copperpour":
                info.filename = "plugins/bin-linux-aarch64/lib/copperpour"
            return info, data
        errs = self.errors_after(edit)
        self.assertIn(
            "plugins/bin-linux-aarch64/lib/copperpour is not in a binary directory",
            " ".join(errs),
        )

    def test_exec_runtime_with_non_launcher_entrypoint_fails(self):
        def edit(name, info, data):
            if name == "plugins/plugin.json":
                plugin = json.loads(data)
                plugin["runtime"]["type"] = "exec"
                plugin["actions"][0]["entrypoint"] = "bin-linux-x86_64/copperpour"
                return info, json.dumps(plugin).encode()
            return info, data
        errs = self.errors_after(edit)
        self.assertEqual(len(errs), 1, errs)
        self.assertIn(
            "entrypoint 'bin-linux-x86_64/copperpour' is not the launcher 'bin/copperpour'",
            errs[0],
        )

    def test_download_size_cap_is_90_mb_and_under_kicads_limit(self):
        # KiCad's addon repository stops downloading at 100 MB; #1712 restores
        # our gate to 90 MB. Restated as literals, not read from the validator.
        self.assertEqual(validate_pcm.MAX_DOWNLOAD_SIZE, 90_000_000)
        self.assertLess(validate_pcm.MAX_DOWNLOAD_SIZE, 100 * 1000 * 1000)

    def test_zip_over_the_cap_fails(self):
        size = self.path.stat().st_size
        saved = validate_pcm.MAX_DOWNLOAD_SIZE
        validate_pcm.MAX_DOWNLOAD_SIZE = size - 1
        self.addCleanup(setattr, validate_pcm, "MAX_DOWNLOAD_SIZE", saved)
        errs = validate_pcm.validate_zip(self.path)
        self.assertEqual(len(errs), 1, errs)
        self.assertIn(f"is {size} bytes", errs[0])


class Submission(unittest.TestCase):
    URL = "https://example.invalid/v0.22.0/"

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        self.version = "0.22.0"
        self.linux_x86 = platform_zip(self.tmp, "linux", version=self.version)
        self.linux_arm = platform_zip(self.tmp, "linux-aarch64", version=self.version)
        result, self.linux_dual = run_merge(
            self.tmp, [self.linux_x86, self.linux_arm], version=self.version
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.macos = platform_zip(self.tmp, "macos", version=self.version)
        self.windows = platform_zip(self.tmp, "windows", version=self.version)
        self.zips = [self.linux_dual, self.macos, self.windows]

    def template(self) -> dict:
        return json.loads((PACKAGING / "metadata.json").read_text(encoding="utf-8"))

    def test_three_per_os_zips_produce_three_encoded_version_entries(self):
        # Pass in reversed order to prove deterministic linux/macos/windows output order.
        meta = submission.build(
            self.template(), list(reversed(self.zips)), self.version, self.URL
        )
        self.assertEqual(len(meta["versions"]), 3)
        expected = [
            ("0.22.1", ["linux"], self.linux_dual, "copperpour-pcm-v0.22.0-linux.zip"),
            ("0.22.2", ["macos"], self.macos, "copperpour-pcm-v0.22.0-macos.zip"),
            ("0.22.3", ["windows"], self.windows, "copperpour-pcm-v0.22.0-windows.zip"),
        ]
        for entry, (ver, platforms, zip_path, filename) in zip(meta["versions"], expected):
            self.assertEqual(entry["version"], ver)
            self.assertEqual(entry["platforms"], platforms)
            self.assertEqual(entry["download_url"], self.URL + filename)
            self.assertEqual(entry["download_size"], zip_path.stat().st_size)
        # KiCad's v1 schema has no AGPL entry; this is its documented fallback.
        self.assertEqual(meta["license"], "open-source")
        self.assertEqual(validate_pcm.validate_metadata(meta, "submission"), [])

    def test_patch_release_offsets_follow_patch_times_ten_plus_os(self):
        patch_dir = self.tmp / "patch"
        patch_dir.mkdir()
        lx = platform_zip(patch_dir, "linux", version="0.22.1")
        la = platform_zip(patch_dir, "linux-aarch64", version="0.22.1")
        result, linux_dual = run_merge(patch_dir, [lx, la], version="0.22.1")
        self.assertEqual(result.returncode, 0, result.stderr)
        mac = platform_zip(patch_dir, "macos", version="0.22.1")
        win = platform_zip(patch_dir, "windows", version="0.22.1")
        meta = submission.build(
            self.template(), [linux_dual, mac, win], "0.22.1", "https://example.invalid/v0.22.1/"
        )
        self.assertEqual([v["version"] for v in meta["versions"]], ["0.22.11", "0.22.12", "0.22.13"])

    def test_settings_retention_in_dual_arch_zip_and_submission(self):
        with zipfile.ZipFile(self.linux_dual) as archive:
            archive_meta = json.loads(archive.read("metadata.json"))
        catalog = self.tmp / "submission.json"
        result = subprocess.run(
            [sys.executable, str(PACKAGING / "pcm-submission-metadata.py"),
             "--version", self.version, "--base-url", self.URL, "--out", str(catalog),
             *map(str, self.zips)],
            capture_output=True, text=True,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        catalog_meta = json.loads(catalog.read_text(encoding="utf-8"))
        settings = "plugins/com_github_copperpour_copperpour/settings.json"
        for source, meta in (("dual-arch Linux ZIP", archive_meta), ("catalog", catalog_meta)):
            rules = meta["keep_on_update"] + meta["versions"][0].get("keep_on_update", [])
            for prefix in ("", "/"):
                with self.subTest(source=source, prefix=prefix):
                    path = prefix + settings
                    self.assertTrue(any(re.search(rule, path) for rule in rules))
                    self.assertFalse(any(re.search(rule, path + ".bak") for rule in rules))
                    sibling = path.replace("settings.json", "plugin.json")
                    self.assertFalse(any(re.search(rule, sibling) for rule in rules))

    def test_single_arch_linux_zip_is_refused(self):
        with self.assertRaisesRegex(ValueError, "must be the dual-arch package"):
            submission.build(
                self.template(), [self.linux_x86, self.macos, self.windows], self.version, self.URL
            )

    def test_missing_platform_is_refused(self):
        with self.assertRaisesRegex(ValueError, "a submission needs one zip each for"):
            submission.build(self.template(), [self.linux_dual, self.macos], self.version, self.URL)

    def test_duplicate_platform_is_refused(self):
        with self.assertRaisesRegex(ValueError, "a second macos package"):
            submission.build(
                self.template(),
                [self.linux_dual, self.macos, self.macos, self.windows],
                self.version,
                self.URL,
            )

    def test_mismatched_version_on_any_platform_is_refused(self):
        other = self.tmp / "other"
        other.mkdir()
        bad_win = platform_zip(other, "windows", version="0.22.1")
        with self.assertRaisesRegex(ValueError, "is not '0.22.3'"):
            submission.build(
                self.template(), [self.linux_dual, self.macos, bad_win], self.version, self.URL
            )


@unittest.skipUnless(shutil.which("bash") and shutil.which("zip"), "needs bash and zip")
class LinuxAarch64Package(unittest.TestCase):
    """build-pcm.sh builds x86_64 and aarch64 zips that merge into dual-arch Linux."""

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)

    def build_linux(self, platform: str, version: str = "0.22.0") -> Path:
        binary = self.tmp / f"copperpour-{platform}"
        binary.write_bytes(MAGIC[platform])
        out = self.tmp / f"out-{platform}"
        built = subprocess.run(
            ["bash", str(PACKAGING / "build-pcm.sh"), "--version", version,
             "--binary", str(binary), "--platform", platform, "--out", str(out)],
            capture_output=True, text=True,
        )
        self.assertEqual(built.returncode, 0, built.stderr)
        self.assertIn(f"copperpour-pcm-v{version}-{platform}.zip", built.stdout)
        return out / f"copperpour-pcm-v{version}-{platform}.zip"

    def test_aarch64_zip_stamps_linux_pcm_version_and_merges_with_x86_64(self):
        arm_zip = self.build_linux("linux-aarch64", version="0.22.0")
        x86_zip = self.build_linux("linux", version="0.22.0")
        self.assertEqual(validate_pcm.validate_zip(arm_zip), [])
        with zipfile.ZipFile(arm_zip) as z:
            meta = json.loads(z.read("metadata.json"))
            self.assertEqual(z.read("plugins/bin/copperpour"), MAGIC["linux-aarch64"])
        self.assertEqual(meta["versions"][0]["platforms"], ["linux"])
        self.assertEqual(meta["versions"][0]["version"], "0.22.1")

        result, merged = run_merge(self.tmp, [x86_zip, arm_zip], version="0.22.0")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(validate_pcm.validate_zip(merged), [])

    def test_default_platform_on_an_aarch64_host_names_the_aarch64_zip(self):
        fake = self.tmp / "fake"
        fake.mkdir()
        uname = fake / "uname"
        uname.write_text(
            '#!/bin/sh\ncase "$1" in -s) echo Linux;; -m) echo aarch64;; esac\n')
        uname.chmod(0o755)
        binary = self.tmp / "copperpour"
        binary.write_bytes(MAGIC["linux-aarch64"])
        out = self.tmp / "default"
        env = dict(os.environ, PATH=f"{fake}{os.pathsep}{os.environ['PATH']}")
        built = subprocess.run(
            ["bash", str(PACKAGING / "build-pcm.sh"), "--version", "0.0.0",
             "--binary", str(binary), "--out", str(out)],
            capture_output=True, text=True, env=env,
        )
        self.assertEqual(built.returncode, 0, built.stderr)
        self.assertTrue((out / "copperpour-pcm-v0.0.0-linux-aarch64.zip").exists())


@unittest.skipIf(os.name != "posix", "pcm-launcher.sh runs under a POSIX sh")
class Launcher(unittest.TestCase):
    """pcm-launcher.sh, run as KiCad installs it, under a uname the test picks."""

    SERVER = """#!/bin/sh
echo "pid $$"
for arg in "$@"; do echo "arg [$arg]"; done
echo "stdin [$(cat)]"
echo "stderr line" >&2
exit 7
"""

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        self.plugins = self.tmp / "plugins"
        (self.plugins / "bin").mkdir(parents=True)
        self.launcher = self.plugins / "bin" / "copperpour"
        shutil.copyfile(PACKAGING / "pcm-launcher.sh", self.launcher)
        self.launcher.chmod(0o755)
        for platform in ("linux-x86_64", "linux-aarch64", "macos"):
            server = self.plugins / f"bin-{platform}" / "copperpour"
            server.parent.mkdir()
            server.write_text(self.SERVER.replace("pid", f"{platform} pid"))
            server.chmod(0o755)
        self.fake = self.tmp / "fake"
        self.fake.mkdir()

    def run_as(self, system: str, machine: str, command=None):
        uname = self.fake / "uname"
        uname.write_text(
            f'#!/bin/sh\ncase "$1" in -s) echo {system};; -m) echo {machine};; esac\n')
        uname.chmod(0o755)
        env = dict(os.environ, PATH=f"{self.fake}{os.pathsep}{os.environ['PATH']}")
        process = subprocess.Popen(
            [str(command or self.launcher), "two words", "--config", ""],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            env=env, cwd=self.tmp,
        )
        out, err = process.communicate(b"request")
        return process, out.decode(), err.decode()

    def test_linux_x86_64_runs_its_server_with_stdio_args_and_status(self):
        process, out, err = self.run_as("Linux", "x86_64")
        self.assertEqual(process.returncode, 7)
        self.assertEqual(err, "stderr line\n")
        self.assertEqual(out.splitlines(), [
            f"linux-x86_64 pid {process.pid}",
            "arg [two words]", "arg [--config]", "arg []",
            "stdin [request]",
        ])

    def test_linux_aarch64_and_arm64_run_the_aarch64_server(self):
        for machine in ("aarch64", "arm64"):
            with self.subTest(machine=machine):
                process, out, err = self.run_as("Linux", machine)
                self.assertEqual(process.returncode, 7)
                self.assertEqual(err, "stderr line\n")
                self.assertEqual(out.splitlines(), [
                    f"linux-aarch64 pid {process.pid}",
                    "arg [two words]", "arg [--config]", "arg []",
                    "stdin [request]",
                ])

    def test_macos_runs_legacy_universal_server(self):
        process, out, _ = self.run_as("Darwin", "arm64")
        self.assertEqual(process.returncode, 7)
        self.assertEqual(out.splitlines()[0], f"macos pid {process.pid}")

    def test_unsupported_machine_fails_on_stderr_only(self):
        process, out, err = self.run_as("Linux", "riscv64")
        self.assertEqual(process.returncode, 126)
        self.assertEqual(out, "")
        self.assertIn("no server for Linux riscv64", err)

    def test_symlink_loop_fails_instead_of_spinning(self):
        loop = self.tmp / "loop"
        loop.symlink_to("loop2")
        (self.tmp / "loop2").symlink_to("loop")
        # A command can't be run through a looping link, so run the launcher's
        # text with $0 naming the loop, as if it had been.
        script = (PACKAGING / "pcm-launcher.sh").read_text()
        result = subprocess.run(
            ["sh", "-c", script, str(loop)], capture_output=True, text=True, timeout=10,
        )
        self.assertEqual(result.returncode, 126)
        self.assertEqual(result.stdout, "")
        self.assertIn("too many levels of symbolic links", result.stderr)

    def test_symlink_to_launcher_finds_the_package(self):
        link_dir = self.tmp / "path-bin"
        link_dir.mkdir()
        link = link_dir / "copperpour"
        link.symlink_to(os.path.relpath(self.launcher, link_dir))
        process, out, _ = self.run_as("Linux", "x86_64", command=link)
        self.assertEqual(process.returncode, 7)
        self.assertEqual(out.splitlines()[0], f"linux-x86_64 pid {process.pid}")
        process, out, _ = self.run_as("Linux", "aarch64", command=link)
        self.assertEqual(process.returncode, 7)
        self.assertEqual(out.splitlines()[0], f"linux-aarch64 pid {process.pid}")


if __name__ == "__main__":
    unittest.main()
