"""Tests for packaging/render-winget-manifest.py and winget.yml."""

import hashlib
import json
import subprocess
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "packaging" / "render-winget-manifest.py"
WORKFLOW = ROOT / ".github" / "workflows" / "winget.yml"
ASSET = "copperpour-v0.21.1-x86_64-pc-windows-msvc.zip"


class RenderWingetManifestTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.dir = Path(temp.name)
        self.out = self.dir / "manifests"
        self.archive = self.write_archive("copperpour.exe")

    def write_archive(self, member: str) -> Path:
        path = self.dir / "archive.zip"
        with zipfile.ZipFile(path, "w") as archive:
            archive.writestr(member, b"MZ")
        self.sha256 = hashlib.sha256(path.read_bytes()).hexdigest()
        return path

    def render(self, **changes) -> subprocess.CompletedProcess:
        release = {
            "tagName": "v0.21.1",
            "isDraft": False,
            "isPrerelease": False,
            "publishedAt": "2026-12-21T21:33:25Z",
            "assets": [{"name": ASSET, "digest": f"sha256:{self.sha256}"}],
        } | changes
        release_json = self.dir / "release.json"
        release_json.write_text(json.dumps(release), encoding="utf-8")
        return subprocess.run(
            [sys.executable, str(SCRIPT), "--release-json", str(release_json),
             "--archive", str(self.archive), "--out", str(self.out)],
            capture_output=True, text=True,
        )

    def test_renders_the_portable_zip_package(self):
        result = self.render()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            sorted(path.name for path in self.out.iterdir()),
            [
                "Copperpour.Copperpour.installer.yaml",
                "Copperpour.Copperpour.locale.en-US.yaml",
                "Copperpour.Copperpour.yaml",
            ],
        )
        for path in self.out.iterdir():
            lines = path.read_text(encoding="utf-8").splitlines()
            self.assertIn("PackageIdentifier: Copperpour.Copperpour", lines)
            self.assertIn("PackageVersion: 0.21.1", lines)
        installer = (self.out / "Copperpour.Copperpour.installer.yaml").read_text(encoding="utf-8")
        for line in (
            "InstallerType: zip",
            "NestedInstallerType: portable",
            "- RelativeFilePath: copperpour.exe",
            "  PortableCommandAlias: copperpour",
            "ReleaseDate: 2026-12-21",
            "  - PackageIdentifier: Microsoft.VCRedist.2015+.x64",
            "  InstallerUrl: https://github.com/Copperpour/Copperpour/releases/download/"
            f"v0.21.1/{ASSET}",
            f"  InstallerSha256: {self.sha256.upper()}",
        ):
            self.assertIn(line, installer.splitlines())
        locale = (self.out / "Copperpour.Copperpour.locale.en-US.yaml").read_text(
            encoding="utf-8"
        )
        for line in (
            "PublisherUrl: https://copperpour.org",
            "PackageUrl: https://copperpour.org",
            "PublisherSupportUrl: https://github.com/Copperpour/Copperpour/issues",
            "LicenseUrl: https://github.com/Copperpour/Copperpour/blob/v0.21.1/LICENSE",
            "ReleaseNotesUrl: https://github.com/Copperpour/Copperpour/releases/tag/v0.21.1",
        ):
            self.assertIn(line, locale.splitlines())

    def test_refuses_an_unpublishable_release(self):
        asset = {"name": ASSET, "digest": f"sha256:{self.sha256}"}
        for message, changes in (
            ("isDraft", {"isDraft": True}),
            ("isPrerelease", {"isPrerelease": True}),
            ("not vX.Y.Z", {"tagName": "v0.21.1-rc1"}),
            ("publishedAt", {"publishedAt": None}),
            ("found 0", {"assets": []}),
            ("release says", {"assets": [asset | {"digest": "sha256:" + "0" * 64}]}),
        ):
            with self.subTest(message):
                result = self.render(**changes)
                self.assertEqual(result.returncode, 1)
                self.assertIn(message, result.stderr)
                self.assertFalse(self.out.exists())

    def test_refuses_an_archive_without_the_executable_at_its_root(self):
        self.write_archive("bin/copperpour.exe")
        result = self.render()
        self.assertEqual(result.returncode, 1)
        self.assertIn("no copperpour.exe", result.stderr)
        self.assertFalse(self.out.exists())

    def test_workflow_contract(self):
        text = WORKFLOW.read_text(encoding="utf-8")
        self.assertIn("types: [published]", text)
        self.assertRegex(text, r"(?m)^permissions:\n  contents: read$")
        self.assertNotRegex(text, r"(?m):\s*write(-all)?\b")
        self.assertIn("!github.event.release.draft", text)
        self.assertIn("!github.event.release.prerelease", text)
        self.assertRegex(text, r"(?m)^    environment: winget$")
        self.assertRegex(text, r"(?m)^  queue: max$")
        # Only the step that opens the pull request may see the token.
        self.assertEqual(text.count("secrets.WINGET_TOKEN"), 1)
        self.assertGreater(
            text.index("secrets.WINGET_TOKEN"), text.index("name: Open the pull request")
        )
        self.assertIn("sha256sum --check", text)
        # Inputs must pass via env:, not raw shell interpolation.
        for script in text.split("run: |")[1:]:
            self.assertNotIn("${{", script.split("\n      - ")[0])


if __name__ == "__main__":
    unittest.main()
