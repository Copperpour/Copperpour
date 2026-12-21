#!/usr/bin/env python3
"""Write the metadata.json for a KiCAD addon repository submission.

  python packaging/pcm-submission-metadata.py --version X.Y.Z \
      --base-url https://github.com/Copperpour/Copperpour/releases/download/vX.Y.Z/ \
      --out dist/copperpour-pcm-vX.Y.Z-metadata.json \
      merged/copperpour-pcm-vX.Y.Z-linux.zip \
      dist/copperpour-pcm-vX.Y.Z-macos.zip \
      dist/copperpour-pcm-vX.Y.Z-windows.zip

KiCad's official repository (gitlab.com/kicad/addons/metadata) lists a package
from a metadata.json whose versions carry download_sha256 and download_url.
Those values exist only once the release zips are built, and they must not
appear in the metadata inside a zip, so packaging/metadata.json stays a
template and this script writes the three per-OS version entries from the
built zips (#1712). Each OS zip carries its own encoded PCM version
(`patch * 10 + os`: 1=linux, 2=macos, 3=windows), and the Linux zip must be
the dual-arch (x86_64 + aarch64) package produced by merge-pcm.py.

The release workflow attaches the result to the GitHub release. A submission
copies its `versions` entries into packages/<identifier>/metadata.json there.

Requires: pip install jsonschema
"""

import argparse
import hashlib
import importlib.util
import json
import sys
import zipfile
from pathlib import Path


_spec = importlib.util.spec_from_file_location(
    "validate_pcm", Path(__file__).parent / "validate-pcm.py"
)
validate_pcm = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(validate_pcm)

PLATFORMS = validate_pcm.PCM_PLATFORMS


def version_entry(
    zip_path: Path, template: dict, release_version: str, base_url: str
) -> tuple[str, dict]:
    """One per-OS version entry for a built zip, from the metadata the zip carries."""
    with zipfile.ZipFile(zip_path) as z:
        inner = json.loads(z.read("metadata.json"))
        names = set(z.namelist())
    if inner.get("identifier") != template["identifier"]:
        raise ValueError(
            f"{zip_path.name}: identifier {inner.get('identifier')!r} is not "
            f"{template['identifier']!r}"
        )
    versions = inner.get("versions", [])
    if len(versions) != 1:
        raise ValueError(
            f"{zip_path.name}: metadata.json must contain one version entry "
            f"(found {len(versions)})"
        )
    entry = dict(versions[0])
    platforms = entry.get("platforms", [])
    if len(platforms) != 1 or platforms[0] not in PLATFORMS:
        raise ValueError(
            f"{zip_path.name}: declares platforms {platforms}; each submission "
            f"zip must declare one OS in {list(PLATFORMS)}"
        )
    platform = platforms[0]
    expected_version = validate_pcm.pcm_version(release_version, platform)
    if entry.get("version") != expected_version:
        raise ValueError(
            f"{zip_path.name}: version {entry.get('version')!r} is not "
            f"{expected_version!r} (expected for {platform} release {release_version!r})"
        )
    if platform == "linux":
        required_linux = [
            validate_pcm.LAUNCHER,
            *(
                prefix + validate_pcm.SERVER_NAMES["linux"]
                for prefix in validate_pcm.LINUX_ARCH_DIRS.values()
            ),
        ]
        missing = [name for name in required_linux if name not in names]
        if missing:
            raise ValueError(
                f"{zip_path.name}: Linux submission zip must be the dual-arch "
                f"package from merge-pcm.py (missing {missing})"
            )

    data = zip_path.read_bytes()
    entry["download_sha256"] = hashlib.sha256(data).hexdigest()
    entry["download_size"] = len(data)
    entry["download_url"] = base_url + zip_path.name
    return platform, entry


def build(template: dict, zips: list[Path], version: str, base_url: str) -> dict:
    entries: dict[str, dict] = {}
    for zip_path in zips:
        platform, entry = version_entry(zip_path, template, version, base_url)
        if platform in entries:
            raise ValueError(f"{zip_path.name}: a second {platform} package")
        entries[platform] = entry

    if sorted(entries) != list(PLATFORMS):
        raise ValueError(
            f"got packages for {sorted(entries)}; a submission needs one zip "
            f"each for {list(PLATFORMS)}"
        )

    meta = dict(template)
    # The repository also checks against the v1 schema, whose license list has
    # no AGPL. "open-source" is its documented fallback for an OSI-approved
    # license; the zip's own metadata keeps the real one.
    meta["license"] = "open-source"
    meta["versions"] = [entries[platform] for platform in PLATFORMS]
    return meta


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--template", type=Path,
                    default=Path(__file__).parent / "metadata.json")
    ap.add_argument("--version", required=True, help="release version X.Y.Z, without a v")
    ap.add_argument("--base-url", required=True,
                    help="release download URL the zip names are appended to")
    ap.add_argument("--out", type=Path, required=True)
    ap.add_argument("zips", type=Path, nargs="+")
    args = ap.parse_args()

    base_url = args.base_url if args.base_url.endswith("/") else args.base_url + "/"
    errors: list[str] = []
    for z in args.zips:
        if z.is_file():
            errors += validate_pcm.validate_zip(z)
        else:
            errors.append(f"{z}: no such file")
    if not errors:
        try:
            meta = build(json.loads(args.template.read_text(encoding="utf-8")),
                         args.zips, args.version, base_url)
        except ValueError as e:
            errors.append(str(e))
        else:
            errors += validate_pcm.validate_metadata(meta, str(args.out))
    if errors:
        for e in errors:
            print(f"FAIL: {e}", file=sys.stderr)
        return 1

    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(json.dumps(meta, indent=2) + "\n", encoding="utf-8")
    names = ", ".join(z.name for z in args.zips)
    print(f"OK: wrote {args.out} for {names}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
