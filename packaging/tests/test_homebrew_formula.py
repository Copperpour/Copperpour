"""Tests for packaging/render-homebrew-formula.py and homebrew-tap.yml."""

import copy
import importlib.util
import json
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "packaging" / "render-homebrew-formula.py"
WORKFLOW = ROOT / ".github" / "workflows" / "homebrew-tap.yml"

_spec = importlib.util.spec_from_file_location("render_homebrew_formula", SCRIPT)
mod = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(mod)

# Digests copied from the published v0.21.1 GitHub release assets.
V0211_DIGESTS = {
    "aarch64-apple-darwin": "1f3b499133d1c196a696295f935f1e9f481bb409bc56c572e1f2720ca44860a8",
    "x86_64-apple-darwin": "a1bf30f701e8f4b2de307cfb800597f140c0fe97a217b9341b7cf93956a0027f",
    "aarch64-unknown-linux-gnu": "01d70ec82a53742ab80efe2f8e87d2d9b696833868b8eeab94a53b2d09ec3ce2",
    "x86_64-unknown-linux-gnu": "869d061df07913f52ad5ca2dd962e5d3c8237b7b82ffac954a0893452df34436",
}


def sample_release(version: str = "0.21.1", include_digests: bool = True) -> dict:
    assets = [
        {
            "name": f"copperpour-pcm-v{version}-macos.zip",
            "digest": "sha256:d69bd3e5d1436e9f28fdeff7b17371ae40139092fdad1e39f4a4d8097850c23b",
        }
    ]
    for target, digest in V0211_DIGESTS.items():
        asset = {"name": f"copperpour-v{version}-{target}.tar.gz"}
        if include_digests:
            asset["digest"] = f"sha256:{digest}"
        assets.append(asset)
    return {
        "tagName": f"v{version}",
        "isDraft": False,
        "isPrerelease": False,
        "assets": assets,
    }


def sample_checksums_text(version: str = "0.21.1", digests: dict[str, str] | None = None) -> str:
    entries = digests if digests is not None else V0211_DIGESTS
    return "".join(
        f"{sha}  tarballs/copperpour-v{version}-{target}.tar.gz\n"
        for target, sha in entries.items()
    )


class RenderHomebrewFormulaTests(unittest.TestCase):
    def test_renders_formula_with_all_four_targets_and_valid_ruby_syntax(self):
        release = sample_release()
        version, resolved = mod.resolve_checksums(release)
        formula = mod.render_formula(version, resolved)

        self.assertEqual(version, "0.21.1")
        self.assertIn('version "0.21.1"', formula)
        self.assertIn('license "AGPL-3.0-only"', formula)
        self.assertIn('homepage "https://github.com/Copperpour/Copperpour"', formula)
        self.assertIn('bin.install "copperpour"', formula)
        self.assertIn(
            'assert_match "copperpour #{version}", shell_output("#{bin}/copperpour --version")',
            formula,
        )
        for target, sha in V0211_DIGESTS.items():
            self.assertIn(
                f'url "https://github.com/Copperpour/Copperpour/releases/download/v#{{version}}/copperpour-v#{{version}}-{target}.tar.gz"',
                formula,
            )
            self.assertIn(f'sha256 "{sha}"', formula)

        if shutil.which("ruby"):
            with tempfile.TemporaryDirectory() as tmp:
                path = Path(tmp) / "copperpour.rb"
                path.write_text(formula, encoding="utf-8")
                res = subprocess.run(["ruby", "-c", str(path)], capture_output=True, text=True)
                self.assertEqual(res.returncode, 0, res.stderr)

    def test_accepts_matching_checksums_and_rejects_missing_api_digests(self):
        text = sample_checksums_text()
        parsed = mod.parse_checksums(text)

        _, resolved_checked = mod.resolve_checksums(
            sample_release(include_digests=True), checksums=parsed
        )
        self.assertEqual(resolved_checked, V0211_DIGESTS)

        with self.assertRaisesRegex(ValueError, "missing sha256 digest"):
            mod.resolve_checksums(sample_release(include_digests=False), checksums=parsed)

    def test_rejects_downgrade_and_allows_upgrade_or_same_version(self):
        with tempfile.TemporaryDirectory() as tmp:
            existing = Path(tmp) / "copperpour.rb"
            # Missing formula allows initial render.
            mod.check_not_downgrade(existing, "0.21.1")

            existing.write_text('class Copperpour < Formula\n  version "0.21.1"\nend\n', encoding="utf-8")
            mod.check_not_downgrade(existing, "0.21.1")
            mod.check_not_downgrade(existing, "0.22.0")
            with self.assertRaisesRegex(ValueError, "downgrade"):
                mod.check_not_downgrade(existing, "0.21.0")
            with self.assertRaisesRegex(ValueError, "downgrade"):
                mod.check_not_downgrade(existing, "0.9.9")

            existing.write_text("class Copperpour < Formula\nend\n", encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "version line"):
                mod.check_not_downgrade(existing, "0.22.0")

    def test_rejects_draft_and_prerelease(self):
        draft = sample_release()
        draft["isDraft"] = True
        with self.assertRaisesRegex(ValueError, "isDraft"):
            mod.resolve_checksums(draft)

        pre = sample_release()
        pre["isPrerelease"] = True
        with self.assertRaisesRegex(ValueError, "isPrerelease"):
            mod.resolve_checksums(pre)

    def test_rejects_invalid_tags_and_repos(self):
        for bad_tag in ("v0.21.1-rc.1", 'v0.21.1#{system("id")}', "v0.21"):
            release = sample_release()
            release["tagName"] = bad_tag
            with self.subTest(tag=bad_tag):
                with self.assertRaisesRegex(ValueError, "semver"):
                    mod.resolve_checksums(release)

        no_v = sample_release()
        no_v["tagName"] = "0.21.1"
        with self.assertRaisesRegex(ValueError, "start with 'v'"):
            mod.resolve_checksums(no_v)

        with self.assertRaisesRegex(ValueError, "repository"):
            mod.resolve_checksums(sample_release(), repo='Copperpour/bad"repo')

    def test_rejects_missing_last_asset_and_duplicate_asset(self):
        last_target = mod.TARGETS[-1][2]
        last_name = mod.archive_name("0.21.1", last_target)
        missing = sample_release()
        missing["assets"] = [a for a in missing["assets"] if a["name"] != last_name]
        with self.assertRaisesRegex(ValueError, last_name):
            mod.resolve_checksums(missing)

        dup = sample_release()
        dup["assets"].append(copy.deepcopy(dup["assets"][-1]))
        with self.assertRaisesRegex(ValueError, "duplicate"):
            mod.resolve_checksums(dup)

    def test_rejects_digest_mismatch_missing_digest_and_bad_checksums(self):
        checksums = mod.parse_checksums(sample_checksums_text())
        last_name = mod.archive_name("0.21.1", "x86_64-unknown-linux-gnu")

        checksums_mismatch = dict(checksums)
        checksums_mismatch[last_name] = "0" * 64
        with self.assertRaisesRegex(ValueError, "mismatch"):
            mod.resolve_checksums(sample_release(), checksums=checksums_mismatch)

        checksums_missing = dict(checksums)
        del checksums_missing[last_name]
        with self.assertRaisesRegex(ValueError, last_name):
            mod.resolve_checksums(sample_release(), checksums=checksums_missing)

        with self.assertRaisesRegex(ValueError, "missing sha256 digest"):
            mod.resolve_checksums(sample_release(include_digests=False))

        bad_digest = sample_release()
        bad_digest["assets"][-1]["digest"] = "md5:deadbeef"
        with self.assertRaisesRegex(ValueError, "unsupported digest"):
            mod.resolve_checksums(bad_digest)

        dup_text = sample_checksums_text() + sample_checksums_text().splitlines()[-1] + "\n"
        with self.assertRaisesRegex(ValueError, "duplicate"):
            mod.parse_checksums(dup_text)

    def test_cli_writes_on_success_and_preserves_existing_file_on_failure(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            rel_path = root / "release.json"
            sum_path = root / "checksums.txt"
            out_path = root / "Formula" / "copperpour.rb"

            rel_path.write_text(json.dumps(sample_release()), encoding="utf-8")
            sum_path.write_text(sample_checksums_text(), encoding="utf-8")

            ok = subprocess.run(
                [
                    sys.executable,
                    str(SCRIPT),
                    "--release-json",
                    str(rel_path),
                    "--checksums",
                    str(sum_path),
                    "--out",
                    str(out_path),
                ],
                capture_output=True,
                text=True,
            )
            self.assertEqual(ok.returncode, 0, ok.stderr)
            original = out_path.read_text(encoding="utf-8")
            self.assertIn('version "0.21.1"', original)

            bad = sample_release()
            bad["isDraft"] = True
            rel_path.write_text(json.dumps(bad), encoding="utf-8")
            fail = subprocess.run(
                [
                    sys.executable,
                    str(SCRIPT),
                    "--release-json",
                    str(rel_path),
                    "--out",
                    str(out_path),
                ],
                capture_output=True,
                text=True,
            )
            self.assertEqual(fail.returncode, 1)
            self.assertIn("isDraft", fail.stderr)
            self.assertEqual(out_path.read_text(encoding="utf-8"), original)

            older = sample_release(version="0.9.9")
            rel_path.write_text(json.dumps(older), encoding="utf-8")
            downgrade = subprocess.run(
                [
                    sys.executable,
                    str(SCRIPT),
                    "--release-json",
                    str(rel_path),
                    "--existing-formula",
                    str(out_path),
                    "--out",
                    str(out_path),
                ],
                capture_output=True,
                text=True,
            )
            self.assertEqual(downgrade.returncode, 1)
            self.assertIn("downgrade", downgrade.stderr)
            self.assertEqual(out_path.read_text(encoding="utf-8"), original)

    def test_workflow_contract(self):
        text = WORKFLOW.read_text(encoding="utf-8")
        self.assertIn("types: [published]", text)
        self.assertNotIn("tags:", text)
        self.assertRegex(text, r"(?m)^permissions:\n  contents: read$")
        self.assertNotRegex(text, r"(?m)^\s*contents:\s*write\b")
        self.assertNotRegex(text, r"(?m)^\s*permissions:\s*write-all\b")
        self.assertIn("!github.event.release.draft", text)
        self.assertIn("!github.event.release.prerelease", text)
        self.assertIn("secrets.HOMEBREW_TAP_TOKEN", text)
        self.assertRegex(text, r"(?m)^    environment: homebrew-tap$")
        self.assertRegex(text, r"(?m)^  queue: max$")
        self.assertIn("packaging/render-homebrew-formula.py", text)
        self.assertIn("--existing-formula tap/Formula/copperpour.rb", text)
        self.assertIn("ruby -c tap/Formula/copperpour.rb", text)
        # User/release tag inputs must pass via env:, not raw shell interpolation.
        self.assertNotIn("gh release view ${{", text)
        self.assertNotIn("gh release download ${{", text)


if __name__ == "__main__":
    unittest.main()
