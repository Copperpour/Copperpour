"""Tests for packaging/validate-pcm.py's metadata, version, and ELF checks.

Run: python -m unittest discover -s packaging/tests -v  (needs jsonschema)
"""

import copy
import importlib.util
import json
import struct
import tempfile
import unittest
import zipfile
from pathlib import Path

PACKAGING = Path(__file__).resolve().parent.parent

_spec = importlib.util.spec_from_file_location(
    "validate_pcm", PACKAGING / "validate-pcm.py"
)
validate_pcm = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(validate_pcm)

# KiCad's addon guidelines (https://dev-docs.kicad.org/en/addons/) cap the
# short description at 150 characters. A literal, not the validator's constant.
GUIDELINE_DESCRIPTION_CAP = 150

# Issue #1712 restores the download cap from the 98 MB v0.21.0 stopgap to 90 MB.
EXPECTED_DOWNLOAD_CAP = 90_000_000


def elf64_header(machine: int, *, little_endian: bool = True, elf_class: int = 2) -> bytes:
    endian = "<" if little_endian else ">"
    ei_data = 1 if little_endian else 2
    return (
        b"\x7fELF"
        + bytes([elf_class, ei_data, 1])
        + b"\x00" * 9
        + struct.pack(f"{endian}HH", 3, machine)
    )


def template() -> dict:
    return json.loads((PACKAGING / "metadata.json").read_text(encoding="utf-8"))


def plugin_manifest() -> dict:
    return json.loads(
        (PACKAGING.parent / "plugin" / "plugin.json").read_text(encoding="utf-8")
    )


def errors(meta: dict) -> list[str]:
    return validate_pcm.validate_metadata(meta, "metadata.json")


class MetadataTemplate(unittest.TestCase):
    def test_repository_template_passes(self):
        self.assertEqual(errors(template()), [])

    def test_download_cap_restored_to_90_mb(self):
        self.assertEqual(validate_pcm.MAX_DOWNLOAD_SIZE, EXPECTED_DOWNLOAD_CAP)

    def test_template_targets_the_vendored_v2_schema(self):
        meta = template()
        self.assertEqual(meta["$schema"], "https://go.kicad.org/pcm/schemas/v2")
        self.assertEqual(validate_pcm.load_schema()["$id"], meta["$schema"])

    def test_license_is_the_crate_license(self):
        # v1's license enum has no AGPL, so this also fails under the v1 schema.
        self.assertEqual(template()["license"], "AGPL-3.0-only")

    def test_template_uses_copperpour_org_website_urls(self):
        meta = template()
        self.assertEqual(meta["author"]["contact"]["web"], "https://copperpour.org")
        self.assertEqual(meta["resources"]["homepage"], "https://copperpour.org")
        self.assertEqual(
            meta["resources"]["repository"], "https://github.com/Copperpour/Copperpour"
        )
        self.assertEqual(
            meta["resources"]["bugtracker"],
            "https://github.com/Copperpour/Copperpour/issues",
        )
        self.assertEqual(meta["identifier"], "com.github.copperpour.copperpour")
        self.assertEqual(
            meta["keep_on_update"],
            ["^/?plugins/com_github_copperpour_copperpour/settings[.]json$"],
        )

    def test_descriptions_quote_no_tool_or_toolset_count(self):
        meta = template()
        plugin = plugin_manifest()
        for label, text in (
            ("description", meta["description"]),
            ("description_full", meta["description_full"]),
            ("plugin.json description", plugin["description"]),
        ):
            # "245 tools", "245+ tools", "245 MCP tools", "22 toolsets"
            self.assertNotRegex(text, r"\d+\+?(\s+[\w-]+)?\s+tool", label)


class PcmVersionEncoding(unittest.TestCase):
    def test_encodes_release_versions_with_per_os_offsets(self):
        expected = {
            ("0.0.0", "linux"): "0.0.1",
            ("0.0.0", "macos"): "0.0.2",
            ("0.0.0", "windows"): "0.0.3",
            ("0.22.0", "linux"): "0.22.1",
            ("0.22.0", "macos"): "0.22.2",
            ("0.22.0", "windows"): "0.22.3",
            ("0.22.1", "linux"): "0.22.11",
            ("0.22.1", "macos"): "0.22.12",
            ("0.22.1", "windows"): "0.22.13",
            ("1.2.99999", "windows"): "1.2.999993",
        }
        for (release, platform), pcm_ver in expected.items():
            with self.subTest(release=release, platform=platform):
                self.assertEqual(validate_pcm.pcm_version(release, platform), pcm_ver)

    def test_rejects_invalid_release_versions_and_platforms(self):
        for bad in ("0.22.0-rc1", "0.22", "v0.22.0", "01.2.3", "0.22.100000"):
            with self.subTest(version=bad):
                with self.assertRaises(ValueError):
                    validate_pcm.pcm_version(bad, "linux")
        with self.assertRaises(ValueError):
            validate_pcm.pcm_version("0.22.0", "freebsd")


class ElfArchDetection(unittest.TestCase):
    def test_identifies_x86_64_and_aarch64_elf64(self):
        self.assertEqual(validate_pcm.identify_elf_arch(elf64_header(62)), "x86_64")
        self.assertEqual(validate_pcm.identify_elf_arch(elf64_header(183)), "aarch64")
        self.assertEqual(
            validate_pcm.identify_elf_arch(elf64_header(183, little_endian=False)),
            "aarch64",
        )

    def test_rejects_non_elf64_or_unsupported_machines(self):
        self.assertIsNone(validate_pcm.identify_elf_arch(elf64_header(243)))  # RISC-V
        self.assertIsNone(validate_pcm.identify_elf_arch(elf64_header(62, elf_class=1)))
        self.assertIsNone(validate_pcm.identify_elf_arch(b"\x7fELF\x02\x01\x01\x00"))
        self.assertIsNone(validate_pcm.identify_elf_arch(b"\xcf\xfa\xed\xfe" + b"\x00" * 16))
        self.assertIsNone(validate_pcm.identify_elf_arch(b"MZ" + b"\x00" * 18))


class SchemaViolation(unittest.TestCase):
    def test_wrong_shapes_are_reported_not_raised(self):
        for key, value in (("description", None), ("versions", ["oops"])):
            meta = template()
            meta[key] = value
            found = errors(meta)
            self.assertEqual(len(found), 1, found)
            self.assertIn(f"schema violation at $.{key}", found[0])


class DescriptionCap(unittest.TestCase):
    def with_description(self, n: int) -> dict:
        meta = template()
        meta["description"] = "x" * n
        return meta

    def test_description_at_the_cap_passes(self):
        self.assertEqual(errors(self.with_description(GUIDELINE_DESCRIPTION_CAP)), [])

    def test_description_over_the_cap_fails(self):
        found = errors(self.with_description(GUIDELINE_DESCRIPTION_CAP + 1))
        self.assertEqual(len(found), 1, found)
        self.assertIn("151 characters", found[0])


class Runtime(unittest.TestCase):
    def with_runtime(self, runtime) -> dict:
        meta = template()
        second = copy.deepcopy(meta["versions"][0])
        second["version"] = "0.0.1"
        second.pop("runtime")
        if runtime is not None:
            second["runtime"] = runtime
        meta["versions"].append(second)
        return meta

    def test_missing_runtime_fails(self):
        # PCM assumes SWIG when `runtime` is absent.
        found = errors(self.with_runtime(None))
        self.assertEqual(len(found), 1, found)
        self.assertIn("version 0.0.1 declares no runtime", found[0])

    def test_swig_runtime_fails(self):
        found = errors(self.with_runtime("swig"))
        self.assertEqual(len(found), 1, found)
        self.assertIn("'swig'", found[0])


class MultiEntryMetadata(unittest.TestCase):
    def submission_meta(self) -> dict:
        meta = template()
        base = meta["versions"][0]
        entries = []
        for ver, platform in (("0.22.1", "linux"), ("0.22.2", "macos"), ("0.22.3", "windows")):
            entry = copy.deepcopy(base)
            entry["version"] = ver
            entry["platforms"] = [platform]
            entry["download_url"] = f"https://example.invalid/v0.22.0/copperpour-pcm-v0.22.0-{platform}.zip"
            entry["download_sha256"] = "a" * 64
            entry["download_size"] = 1024
            entry["install_size"] = 2048
            entries.append(entry)
        meta["versions"] = entries
        return meta

    def test_valid_three_os_submission_metadata_passes(self):
        self.assertEqual(errors(self.submission_meta()), [])

    def test_duplicate_version_fails(self):
        meta = self.submission_meta()
        meta["versions"][2]["version"] = meta["versions"][0]["version"]
        found = errors(meta)
        self.assertTrue(any("duplicate version '0.22.1'" in e for e in found), found)

    def test_multi_platform_entry_fails(self):
        meta = self.submission_meta()
        meta["versions"][0]["platforms"] = ["linux", "macos"]
        found = errors(meta)
        self.assertTrue(any("must target exactly one OS" in e for e in found), found)

    def test_overlapping_platforms_across_entries_fail(self):
        meta = self.submission_meta()
        meta["versions"][2]["platforms"] = ["linux"]
        found = errors(meta)
        self.assertTrue(any("platform 'linux' is declared by both" in e for e in found), found)

    def test_missing_platforms_in_submission_entry_fails(self):
        meta = self.submission_meta()
        meta["versions"][2].pop("platforms")
        found = errors(meta)
        self.assertTrue(any("declares no 'platforms'" in e for e in found), found)


class IpcAction(unittest.TestCase):
    def test_settings_action_shows_button_with_python_launcher(self):
        plugin = plugin_manifest()
        self.assertEqual(plugin["runtime"]["type"], "python")
        action, = [a for a in plugin["actions"] if a["identifier"] == "settings"]
        self.assertEqual(action["name"], "Copperpour Settings")
        self.assertEqual(action["entrypoint"], "settings_launcher.py")
        self.assertEqual(action["scopes"], ["pcb"])
        self.assertIs(action.get("show-button"), True)
        self.assertTrue(action.get("icons-light"))
        self.assertTrue(action.get("icons-dark"))


def package_metadata(install_size) -> dict:
    meta = template()
    v = meta["versions"][0]
    meta["versions"] = [v]
    v["version"] = "0.0.1"
    v["platforms"] = ["linux"]
    for field in ("download_sha256", "download_url", "download_size"):
        v.pop(field, None)
    if install_size is None:
        v.pop("install_size", None)
    else:
        v["install_size"] = install_size
    return meta


class InstallSize(unittest.TestCase):
    """install_size must count every file in the zip, metadata.json included (#398)."""

    FILES = {
        "plugins/__init__.py": b"# launcher\n",
        "plugins/plugin.json": json.dumps({"actions": []}).encode(),
        "plugins/settings_launcher.py": b"# launcher\n",
        "plugins/requirements.txt": b"# no third-party dependencies\n",
        "plugins/native_bridge.py": b"# bridge\n",
        "plugins/resources/icon.png": b"\x89PNG" + b"\0" * 64,
        "resources/icon.png": b"\x89PNG" + b"\0" * 64,
        "plugins/bin/copperpour": elf64_header(62),
    }

    def errors_for(self, size_of, *, omit=None) -> list[str]:
        """Validate a zip whose install_size is `size_of(others, metadata_len)`."""
        files = {name: data for name, data in self.FILES.items() if name != omit}
        others = sum(len(b) for b in files.values())
        # Settle the metadata's own length the way the build scripts do.
        size = others
        for _ in range(8):
            blob = json.dumps(package_metadata(size), indent=2).encode()
            if others + len(blob) == size:
                break
            size = others + len(blob)
        declared = size_of(others, len(blob))
        blob = json.dumps(package_metadata(declared), indent=2).encode()
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "copperpour-pcm-v0.0.0-linux.zip"
            with zipfile.ZipFile(path, "w") as z:
                z.writestr("metadata.json", blob)
                for name, data in files.items():
                    info = zipfile.ZipInfo(name)
                    info.create_system = 3  # zip -X on Linux keeps the mode
                    info.external_attr = (0o100755 if "/bin/" in name else 0o100644) << 16
                    z.writestr(info, data)
            return validate_pcm.validate_zip(path)

    def test_total_with_metadata_passes(self):
        self.assertEqual(self.errors_for(lambda others, meta: others + meta), [])

    def test_missing_python_requirements_fails(self):
        errs = self.errors_for(lambda others, meta: others + meta, omit="plugins/requirements.txt")
        self.assertEqual(len(errs), 1, errs)
        self.assertIn("missing required entry plugins/requirements.txt", errs[0])

    def test_total_without_metadata_fails(self):
        # What build-pcm.sh and build-pcm.ps1 wrote for v0.16.0.
        errs = self.errors_for(lambda others, meta: others)
        self.assertEqual(len(errs), 1, errs)
        self.assertIn("metadata.json included", errs[0])

    def test_missing_install_size_fails(self):
        errs = self.errors_for(lambda others, meta: None)
        self.assertEqual(len(errs), 1, errs)
        self.assertIn("declares no install_size", errs[0])


if __name__ == "__main__":
    unittest.main()
