#!/usr/bin/env python3
"""Render the WinGet manifests for Copperpour from a published release.

  python packaging/render-winget-manifest.py \
      --release-json release.json \
      --archive copperpour-v0.21.1-x86_64-pc-windows-msvc.zip \
      --out manifests

`release.json` matches `gh release view <tag> --json
tagName,isDraft,isPrerelease,publishedAt,assets`. Drafts, prereleases, non-semver
tags, an archive whose SHA-256 differs from the release asset's and an archive
without `copperpour.exe` at its root are rejected before `--out` is touched.

Uses only the Python standard library.
"""

import argparse
import hashlib
import json
import re
import sys
import zipfile
from pathlib import Path

PACKAGE_ID = "Copperpour.Copperpour"
REPO_URL = "https://github.com/Copperpour/Copperpour"
HOMEPAGE_URL = "https://copperpour.org"
SCHEMA_VERSION = "1.10.0"
EXE = "copperpour.exe"
TAG_RE = re.compile(r"v((?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*))")
DATE_RE = re.compile(r"(\d{4}-\d{2}-\d{2})T.*")


def release_facts(release: dict, archive: Path) -> dict[str, str]:
    """Validate the release and `archive`; return the values the manifests need."""
    for flag in ("isDraft", "isPrerelease"):
        if release.get(flag) is not False:
            raise ValueError(f"release {flag} must be false (got {release.get(flag)!r})")

    tag = TAG_RE.fullmatch(release.get("tagName") or "")
    if not tag:
        raise ValueError(f"release tagName {release.get('tagName')!r} is not vX.Y.Z")
    version = tag[1]

    published = DATE_RE.fullmatch(release.get("publishedAt") or "")
    if not published:
        raise ValueError(f"invalid publishedAt {release.get('publishedAt')!r}")

    name = f"copperpour-v{version}-x86_64-pc-windows-msvc.zip"
    digests = [a.get("digest") for a in release.get("assets", []) if a.get("name") == name]
    if len(digests) != 1:
        raise ValueError(f"expected one release asset {name!r} (found {len(digests)})")
    sha256 = hashlib.sha256(archive.read_bytes()).hexdigest()
    if digests[0] != f"sha256:{sha256}":
        raise ValueError(f"{name}: archive is sha256:{sha256}, release says {digests[0]}")

    with zipfile.ZipFile(archive) as contents:
        if EXE not in contents.namelist():
            raise ValueError(f"{name}: no {EXE} at the archive root")

    return {
        "version": version,
        "date": published[1],
        "sha256": sha256.upper(),
        "url": f"{REPO_URL}/releases/download/v{version}/{name}",
    }


def render_manifests(facts: dict[str, str]) -> dict[str, str]:
    """Return `{file name: YAML}` for the three files winget-pkgs requires."""

    def manifest(kind: str, body: str) -> str:
        return (
            f"# yaml-language-server: $schema=https://aka.ms/winget-manifest.{kind}"
            f".{SCHEMA_VERSION}.schema.json\n\n"
            f"PackageIdentifier: {PACKAGE_ID}\n"
            f"PackageVersion: {facts['version']}\n"
            f"{body}"
            f"ManifestType: {kind}\n"
            f"ManifestVersion: {SCHEMA_VERSION}\n"
        )

    # The MSVC build imports VCRUNTIME140.dll, which a clean Windows lacks.
    installer = f"""\
InstallerType: zip
NestedInstallerType: portable
NestedInstallerFiles:
- RelativeFilePath: {EXE}
  PortableCommandAlias: copperpour
Commands:
- copperpour
ReleaseDate: {facts['date']}
Dependencies:
  PackageDependencies:
  - PackageIdentifier: Microsoft.VCRedist.2015+.x64
Installers:
- Architecture: x64
  InstallerUrl: {facts['url']}
  InstallerSha256: {facts['sha256']}
"""
    locale = f"""\
PackageLocale: en-US
Publisher: Copperpour
PublisherUrl: {HOMEPAGE_URL}
PublisherSupportUrl: {REPO_URL}/issues
PackageName: Copperpour
PackageUrl: {HOMEPAGE_URL}
License: AGPL-3.0-only
LicenseUrl: {REPO_URL}/blob/v{facts['version']}/LICENSE
ShortDescription: AI-assisted KiCad schematic and PCB design via the Model Context Protocol.
Moniker: copperpour
Tags:
- eda
- kicad
- mcp
- pcb
ReleaseNotesUrl: {REPO_URL}/releases/tag/v{facts['version']}
"""
    return {
        f"{PACKAGE_ID}.yaml": manifest("version", "DefaultLocale: en-US\n"),
        f"{PACKAGE_ID}.installer.yaml": manifest("installer", installer),
        f"{PACKAGE_ID}.locale.en-US.yaml": manifest("defaultLocale", locale),
    }


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--release-json", type=Path, required=True)
    ap.add_argument("--archive", type=Path, required=True, help="downloaded Windows zip")
    ap.add_argument("--out", type=Path, required=True, help="output directory")
    args = ap.parse_args()

    try:
        release = json.loads(args.release_json.read_text(encoding="utf-8"))
        manifests = render_manifests(release_facts(release, args.archive))
    except (OSError, ValueError, zipfile.BadZipFile) as error:
        print(f"FAIL: {error}", file=sys.stderr)
        return 1

    args.out.mkdir(parents=True, exist_ok=True)
    for name, text in manifests.items():
        (args.out / name).write_text(text, encoding="utf-8", newline="\n")
    print(f"OK: wrote {len(manifests)} manifests to {args.out}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
