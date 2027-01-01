"""Tests for packaging/mcp-registry-server.py, mcp-server.json, and mcp-registry.yml.

Run: python -m unittest discover -s packaging/tests -v  (needs jsonschema)
"""

import copy
import hashlib
import importlib.util
import json
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PACKAGING = ROOT / "packaging"
SCRIPT = PACKAGING / "mcp-registry-server.py"
TEMPLATE = PACKAGING / "mcp-server.json"
WORKFLOW = ROOT / ".github" / "workflows" / "mcp-registry.yml"
INSTALL_ACTION = ROOT / ".github" / "actions" / "install-mcp-publisher" / "action.yml"


def _load(name: str, filename: str):
    spec = importlib.util.spec_from_file_location(name, PACKAGING / filename)
    mod = importlib.util.module_from_spec(spec)
    assert spec is not None and spec.loader is not None
    spec.loader.exec_module(mod)
    return mod


build_mcpb = _load("build_mcpb", "build-mcpb.py")
mcp_registry = _load("mcp_registry_server", "mcp-registry-server.py")

# Realistic minimal executable headers (ELF64 little-endian e_machine 62 = x86_64, 183 = aarch64).
STUB_BINARIES = {
    "windows": b"MZ\x90\x00" + b"\x00" * 16,
    "macos": b"\xca\xfe\xba\xbe" + b"\x00" * 16,
    "linux": b"\x7fELF\x02\x01\x01\x00" + b"\x00" * 8 + b"\x03\x00\x3e\x00",
    "linux-aarch64": b"\x7fELF\x02\x01\x01\x00" + b"\x00" * 8 + b"\x03\x00\xb7\x00",
}


def template() -> dict:
    return json.loads(TEMPLATE.read_text(encoding="utf-8"))


def build_all_stub_bundles(
    root: Path,
    version: str = "0.21.1",
    overrides: dict[str, bytes] | None = None,
) -> dict[str, Path]:
    overrides = overrides or {}
    root.mkdir(parents=True, exist_ok=True)
    dist = root / "mcpb"
    built: dict[str, Path] = {}
    for platform, default_blob in STUB_BINARIES.items():
        stub = root / f"stub-{platform}"
        stub.write_bytes(overrides.get(platform, default_blob))
        bundle = build_mcpb.build_bundle(version, stub, platform, dist)
        built[build_mcpb.PLATFORMS[platform]["artifact_suffix"]] = bundle
    return built


def sample_release(
    bundles: dict[str, Path],
    version: str = "0.21.1",
    include_digests: bool = True,
) -> dict:
    assets = [
        {
            "name": f"copperpour-pcm-v{version}-macos.zip",
            "digest": "sha256:" + "a" * 64,
        }
    ]
    for path in bundles.values():
        asset: dict[str, str] = {"name": path.name}
        if include_digests:
            asset["digest"] = "sha256:" + hashlib.sha256(path.read_bytes()).hexdigest()
        assets.append(asset)
    return {
        "tagName": f"v{version}",
        "isDraft": False,
        "isPrerelease": False,
        "assets": assets,
    }


class TemplateValidationTests(unittest.TestCase):
    def test_repository_template_passes(self):
        self.assertEqual(
            mcp_registry.validate_server_json(
                template(), "mcp-server.json", require_packages=False
            ),
            [],
        )

    def test_template_matches_schema_and_namespace(self):
        doc = template()
        self.assertEqual(
            doc["$schema"],
            "https://static.modelcontextprotocol.io/schemas/2025-12-11/server.schema.json",
        )
        self.assertEqual(
            mcp_registry.load_schema()["$id"],
            "https://static.modelcontextprotocol.io/schemas/2025-12-11/server.schema.json",
        )
        self.assertEqual(doc["name"], "io.github.Copperpour/copperpour")
        self.assertEqual(doc["websiteUrl"], "https://copperpour.org")
        self.assertEqual(
            doc["repository"]["url"], "https://github.com/Copperpour/Copperpour"
        )
        self.assertNotIn("packages", doc)
        self.assertLessEqual(len(doc["description"]), 100)
        self.assertNotRegex(doc["description"], r"\d+\+?(\s+[\w-]+)?\s+tool")

    def test_rejects_template_with_hardcoded_packages(self):
        doc = template()
        doc["packages"] = []
        found = mcp_registry.validate_server_json(
            doc, "mcp-server.json", require_packages=False
        )
        self.assertTrue(any("must not hardcode packages" in e for e in found), found)

    def test_reports_schema_violation_without_raising(self):
        doc = template()
        doc["description"] = "x" * 101
        found = mcp_registry.validate_server_json(
            doc, "mcp-server.json", require_packages=False
        )
        self.assertEqual(len(found), 1, found)
        self.assertIn("schema violation at $.description", found[0])

    def test_rejects_wrong_schema_name_version_and_urls(self):
        cases = [
            ("$schema", "https://static.modelcontextprotocol.io/schemas/2025-09-29/server.schema.json", "$schema must be"),
            ("name", "io.github.copperpour/copperpour", "name must be"),
            ("title", "Other", "title must be"),
            ("description", "Server with 42 tools for KiCad", "must not hardcode tool"),
            ("version", "latest", "stable X.Y.Z semver"),
            ("version", "^1.0.0", "stable X.Y.Z semver"),
            ("version", "01.2.3", "stable X.Y.Z semver"),
            ("version", "0.21.1\n", "stable X.Y.Z semver"),
            ("websiteUrl", "http://copperpour.org", "websiteUrl must use https://"),
        ]
        for field, value, needle in cases:
            with self.subTest(field=field, value=value):
                doc = template()
                doc[field] = value
                found = mcp_registry.validate_server_json(
                    doc, "mcp-server.json", require_packages=False
                )
                self.assertTrue(any(needle in e for e in found), found)

    def test_rejects_non_https_icon_and_bad_repository(self):
        bad_icon = template()
        bad_icon["icons"][0]["src"] = "http://example.com/icon.png"
        found = mcp_registry.validate_server_json(
            bad_icon, "mcp-server.json", require_packages=False
        )
        self.assertTrue(any("icons[0].src must use https://" in e for e in found), found)

        bad_repo = template()
        bad_repo["repository"]["id"] = "999"
        found = mcp_registry.validate_server_json(
            bad_repo, "mcp-server.json", require_packages=False
        )
        self.assertTrue(any("repository.id must be" in e for e in found), found)


class RenderFromBundlesTests(unittest.TestCase):
    def test_renders_all_four_bundles_in_deterministic_order(self):
        with tempfile.TemporaryDirectory() as td:
            bundles = build_all_stub_bundles(Path(td), version="0.21.1")
            # Pass inputs in reversed order to verify deterministic output ordering.
            doc = mcp_registry.render_from_bundles(
                template(), list(reversed(list(bundles.values()))), "0.21.1"
            )
            self.assertEqual(doc["version"], "0.21.1")
            self.assertEqual(len(doc["packages"]), 4)
            expected_suffixes = [
                "windows-x86_64",
                "macos-universal",
                "linux-x86_64",
                "linux-aarch64",
            ]
            for pkg, suffix in zip(doc["packages"], expected_suffixes):
                expected_url = (
                    "https://github.com/Copperpour/Copperpour/releases/download/"
                    f"v0.21.1/copperpour-v0.21.1-{suffix}.mcpb"
                )
                expected_sha = hashlib.sha256(bundles[suffix].read_bytes()).hexdigest()
                self.assertEqual(pkg["registryType"], "mcpb")
                self.assertNotIn("registryBaseUrl", pkg)
                self.assertEqual(pkg["identifier"], expected_url)
                self.assertEqual(pkg["fileSha256"], expected_sha)
                self.assertEqual(pkg["transport"], {"type": "stdio"})

    def test_rejects_missing_first_or_last_bundle(self):
        with tempfile.TemporaryDirectory() as td:
            bundles = list(build_all_stub_bundles(Path(td), version="0.21.1").values())
            for drop_index in (0, -1):
                subset = [p for i, p in enumerate(bundles) if i != (drop_index % len(bundles))]
                with self.subTest(drop_index=drop_index):
                    with self.assertRaisesRegex(ValueError, "missing required MCPB bundles"):
                        mcp_registry.render_from_bundles(template(), subset, "0.21.1")

    def test_rejects_duplicate_and_unexpected_bundle(self):
        with tempfile.TemporaryDirectory() as td:
            bundles = list(build_all_stub_bundles(Path(td), version="0.21.1").values())
            with self.assertRaisesRegex(ValueError, "duplicate bundle"):
                mcp_registry.render_from_bundles(template(), bundles + [bundles[-1]], "0.21.1")

            wrong_name = Path(td) / "copperpour-v0.21.1-freebsd-x86_64.mcpb"
            wrong_name.write_bytes(bundles[0].read_bytes())
            with self.assertRaisesRegex(ValueError, "unexpected bundle filename"):
                mcp_registry.render_from_bundles(template(), bundles[:-1] + [wrong_name], "0.21.1")

    def test_rejects_swapped_linux_elf_architectures(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            bad_x64 = build_all_stub_bundles(
                root / "bad-x64",
                version="0.21.1",
                overrides={"linux": STUB_BINARIES["linux-aarch64"]},
            )
            with self.assertRaisesRegex(ValueError, "expected 'x86_64'"):
                mcp_registry.render_from_bundles(
                    template(), list(bad_x64.values()), "0.21.1"
                )

            bad_arm64 = build_all_stub_bundles(
                root / "bad-arm64",
                version="0.21.1",
                overrides={"linux-aarch64": STUB_BINARIES["linux"]},
            )
            with self.assertRaisesRegex(ValueError, "expected 'aarch64'"):
                mcp_registry.render_from_bundles(
                    template(), list(bad_arm64.values()), "0.21.1"
                )

    def test_rejects_swapped_windows_and_macos_bundles(self):
        with tempfile.TemporaryDirectory() as td:
            bundles = build_all_stub_bundles(Path(td), version="0.21.1")
            windows, macos = bundles["windows-x86_64"], bundles["macos-universal"]
            windows_bytes = windows.read_bytes()
            windows.write_bytes(macos.read_bytes())
            macos.write_bytes(windows_bytes)
            for first, declared in ((windows, "darwin"), (macos, "win32")):
                ordered = [first] + [p for p in bundles.values() if p != first]
                with self.subTest(bundle=first.name):
                    with self.assertRaisesRegex(
                        ValueError, f"{first.name}: declares platform '{declared}'"
                    ):
                        mcp_registry.render_from_bundles(template(), ordered, "0.21.1")

    def test_rejects_mismatched_version_or_os_magic(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            bundles = build_all_stub_bundles(root, version="0.21.1")
            with self.assertRaisesRegex(ValueError, "unexpected bundle filename"):
                mcp_registry.render_from_bundles(template(), list(bundles.values()), "0.22.0")

            bad_root = root / "bad-magic"
            bad_bundles = build_all_stub_bundles(
                bad_root,
                version="0.21.1",
                overrides={"macos": STUB_BINARIES["windows"]},
            )
            with self.assertRaisesRegex(ValueError, "contradicting declared platform"):
                mcp_registry.render_from_bundles(
                    template(), list(bad_bundles.values()), "0.21.1"
                )

    def test_validate_server_json_rejects_registry_base_url_and_bad_package_fields(self):
        with tempfile.TemporaryDirectory() as td:
            bundles = build_all_stub_bundles(Path(td), version="0.21.1")
            valid_doc = mcp_registry.render_from_bundles(
                template(), list(bundles.values()), "0.21.1"
            )

            with_base = copy.deepcopy(valid_doc)
            with_base["packages"][-1]["registryBaseUrl"] = "https://github.com"
            found = mcp_registry.validate_server_json(
                with_base, "server.json", require_packages=True
            )
            self.assertTrue(any("must not set registryBaseUrl" in e for e in found), found)

            wrong_url = copy.deepcopy(valid_doc)
            wrong_url["packages"][-1]["identifier"] = (
                "https://github.com/Copperpour/Copperpour/releases/download/"
                "v0.21.0/copperpour-v0.21.0-linux-aarch64.mcpb"
            )
            found = mcp_registry.validate_server_json(
                wrong_url, "server.json", require_packages=True
            )
            self.assertEqual(len(found), 1, found)
            self.assertIn("packages[3]: identifier is", found[0])

            bad_transport = copy.deepcopy(valid_doc)
            bad_transport["packages"][-1]["transport"] = {
                "type": "sse",
                "url": "https://example.com/sse",
            }
            found = mcp_registry.validate_server_json(
                bad_transport, "server.json", require_packages=True
            )
            self.assertTrue(any("transport must be" in e for e in found), found)

            missing_sha = copy.deepcopy(valid_doc)
            del missing_sha["packages"][-1]["fileSha256"]
            found = mcp_registry.validate_server_json(
                missing_sha, "server.json", require_packages=True
            )
            self.assertTrue(any("invalid or missing fileSha256" in e for e in found), found)

            oversized = copy.deepcopy(valid_doc)
            oversized["_meta"] = {
                "io.modelcontextprotocol.registry/publisher-provided": {
                    "pad": "a" * mcp_registry.MAX_SUBMISSION_BYTES
                }
            }
            found = mcp_registry.validate_server_json(
                oversized, "server.json", require_packages=True
            )
            self.assertTrue(any("exceeding the" in e for e in found), found)


class RenderFromReleaseTests(unittest.TestCase):
    def test_renders_from_published_release_and_verifies_digests(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            bundles = build_all_stub_bundles(root, version="0.21.1")
            release = sample_release(bundles, version="0.21.1")
            doc = mcp_registry.render_from_release(template(), release, root / "mcpb")
            self.assertEqual(doc["version"], "0.21.1")
            self.assertEqual(len(doc["packages"]), 4)

    def test_rejects_draft_prerelease_and_bad_tags(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            bundles = build_all_stub_bundles(root, version="0.21.1")

            draft = sample_release(bundles)
            draft["isDraft"] = True
            with self.assertRaisesRegex(ValueError, "isDraft"):
                mcp_registry.render_from_release(template(), draft, root / "mcpb")

            pre = sample_release(bundles)
            pre["isPrerelease"] = True
            with self.assertRaisesRegex(ValueError, "isPrerelease"):
                mcp_registry.render_from_release(template(), pre, root / "mcpb")

            for bad_tag, pattern in (
                ("0.21.1", "start with 'v'"),
                ("v0.21.1-rc.1", "stable X.Y.Z semver"),
                ("v0.21", "stable X.Y.Z semver"),
                ("v01.2.3", "stable X.Y.Z semver"),
                ("vv0.21.1", "stable X.Y.Z semver"),
                ("v0.21.1\n", "stable X.Y.Z semver"),
            ):
                rel = sample_release(bundles)
                rel["tagName"] = bad_tag
                with self.subTest(bad_tag=bad_tag):
                    with self.assertRaisesRegex(ValueError, pattern):
                        mcp_registry.render_from_release(template(), rel, root / "mcpb")

    def test_rejects_missing_asset_duplicate_asset_and_digest_errors(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            bundles = build_all_stub_bundles(root, version="0.21.1")
            last_name = bundles["linux-aarch64"].name

            missing = sample_release(bundles)
            missing["assets"] = [a for a in missing["assets"] if a["name"] != last_name]
            with self.assertRaisesRegex(ValueError, last_name):
                mcp_registry.render_from_release(template(), missing, root / "mcpb")

            dup = sample_release(bundles)
            dup["assets"].append(copy.deepcopy(dup["assets"][-1]))
            with self.assertRaisesRegex(ValueError, "duplicate release asset"):
                mcp_registry.render_from_release(template(), dup, root / "mcpb")

            no_digest = sample_release(bundles, include_digests=False)
            with self.assertRaisesRegex(ValueError, "missing sha256 digest"):
                mcp_registry.render_from_release(template(), no_digest, root / "mcpb")

            bad_digest = sample_release(bundles)
            bad_digest["assets"][-1]["digest"] = "md5:deadbeef"
            with self.assertRaisesRegex(ValueError, "unsupported digest"):
                mcp_registry.render_from_release(template(), bad_digest, root / "mcpb")

            mismatch = sample_release(bundles)
            for asset in mismatch["assets"]:
                if asset["name"] == last_name:
                    asset["digest"] = "sha256:" + "0" * 64
            with self.assertRaisesRegex(ValueError, "checksum mismatch"):
                mcp_registry.render_from_release(template(), mismatch, root / "mcpb")


class CliAndWorkflowContractTests(unittest.TestCase):
    def test_cli_writes_atomically_and_preserves_existing_file_on_failure(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            bundles = build_all_stub_bundles(root, version="0.21.1")
            release_path = root / "release.json"
            out_path = root / "out" / "server.json"
            release_path.write_text(
                json.dumps(sample_release(bundles, version="0.21.1")), encoding="utf-8"
            )

            ok = subprocess.run(
                [
                    sys.executable,
                    str(SCRIPT),
                    "from-release",
                    "--release-json",
                    str(release_path),
                    "--bundles-dir",
                    str(root / "mcpb"),
                    "--out",
                    str(out_path),
                ],
                capture_output=True,
                text=True,
            )
            self.assertEqual(ok.returncode, 0, ok.stderr)
            original = out_path.read_text(encoding="utf-8")

            val = subprocess.run(
                [
                    sys.executable,
                    str(SCRIPT),
                    "validate",
                    "--expected-version",
                    "0.21.1",
                    "--server",
                    str(out_path),
                ],
                capture_output=True,
                text=True,
            )
            self.assertEqual(val.returncode, 0, val.stderr)

            bad_rel = sample_release(bundles, version="0.21.1")
            bad_rel["isDraft"] = True
            release_path.write_text(json.dumps(bad_rel), encoding="utf-8")
            fail = subprocess.run(
                [
                    sys.executable,
                    str(SCRIPT),
                    "from-release",
                    "--release-json",
                    str(release_path),
                    "--bundles-dir",
                    str(root / "mcpb"),
                    "--out",
                    str(out_path),
                ],
                capture_output=True,
                text=True,
            )
            self.assertEqual(fail.returncode, 1)
            self.assertIn("isDraft", fail.stderr)
            self.assertEqual(out_path.read_text(encoding="utf-8"), original)

            double_v = subprocess.run(
                [
                    sys.executable,
                    str(SCRIPT),
                    "render",
                    "--version",
                    "vv0.21.1",
                    "--out",
                    str(out_path),
                    *(str(p) for p in bundles.values()),
                ],
                capture_output=True,
                text=True,
            )
            self.assertEqual(double_v.returncode, 1)
            self.assertIn("stable X.Y.Z semver", double_v.stderr)
            self.assertEqual(out_path.read_text(encoding="utf-8"), original)

    def test_registry_python_dependencies_are_hash_locked(self):
        install = (
            "python -m pip install --only-binary :all: --require-hashes "
            "-r packaging/mcp-registry-requirements.txt"
        )
        wf = WORKFLOW.read_text(encoding="utf-8")
        lines = [line.strip() for line in wf.splitlines() if "pip install" in line]
        self.assertEqual(lines, [install])
        # The PR packaging job installs the same lock, so a broken one fails before release.
        self.assertIn(install, (WORKFLOW.parent / "ci.yml").read_text(encoding="utf-8"))

    def test_mcp_registry_workflow_and_installer_contract(self):
        wf = WORKFLOW.read_text(encoding="utf-8")
        self.assertIn("types: [published]", wf)
        self.assertNotIn("tags:", wf)
        self.assertRegex(wf, r"(?m)^permissions:\n  contents: read$")
        self.assertNotRegex(wf, r"(?m)^\s*contents:\s*write\b")
        self.assertNotRegex(wf, r"(?m)^\s*permissions:\s*write-all\b")
        self.assertRegex(wf, r"(?m)^  queue: max$")
        self.assertIn("default: true", wf)
        # Release tags must pass via env:, not raw shell interpolation.
        self.assertNotIn("gh release view ${{", wf)
        self.assertNotIn("gh release download ${{", wf)

        # Split into prepare (read-only, runs pip + validate) and publish (isolated OIDC).
        prepare_section, sep, publish_section = wf.partition("\n  publish:\n")
        self.assertTrue(sep, "mcp-registry.yml must define a separate publish job")
        self.assertNotRegex(prepare_section, r"(?m)^\s*id-token:\s*write\b")
        self.assertIn("packaging/mcp-registry-server.py from-release", prepare_section)
        self.assertIn("mcp-publisher validate server.json", prepare_section)
        # release.yml only warns about a failed live validation; here it must fail.
        validate_step = prepare_section.partition("- name: Validate server.json")[2]
        self.assertIn("exit 1\n", validate_step.partition("- name:")[0])
        self.assertNotIn("continue-on-error", wf)
        self.assertIn("!github.event.release.draft", prepare_section)
        self.assertIn("!github.event.release.prerelease", prepare_section)

        self.assertIn("needs: prepare", publish_section)
        self.assertIn("id-token: write", publish_section)
        # Published entries can't be taken back, so pin the whole condition: a manual
        # run publishes only with dry_run off, from main or a release tag.
        condition = re.search(r"(?m)^    if: >-\n((?:      .*\n)+)", publish_section)
        self.assertIsNotNone(condition, "the publish job must have an if: condition")
        self.assertEqual(
            " ".join(condition.group(1).split()),
            "github.repository == 'Copperpour/Copperpour' && "
            "(github.event_name == 'release' || (!inputs.dry_run && "
            "(github.ref == 'refs/heads/main' || startsWith(github.ref, 'refs/tags/v'))))",
        )
        self.assertNotIn("pip install", publish_section)
        self.assertIn("./.github/actions/install-mcp-publisher", publish_section)
        self.assertIn("mcp-publisher login github-oidc", publish_section)
        self.assertIn("mcp-publisher publish --skip-existing server.json", publish_section)

        action = INSTALL_ACTION.read_text(encoding="utf-8")
        self.assertIn('version="v1.8.42"', action)
        self.assertIn("sha256sum --check -", action)
        self.assertIn("--proto '=https' --tlsv1.2", action)
        self.assertIn('uname -s', action)
        self.assertNotIn("releases/latest", action)


if __name__ == "__main__":
    unittest.main()
