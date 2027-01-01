#!/usr/bin/env python3
"""Render the Homebrew formula for Copperpour from release metadata.

  python packaging/render-homebrew-formula.py \
      --release-json release.json \
      --checksums checksums.txt \
      --out Formula/copperpour.rb

`release.json` matches `gh release view <tag> --json
tagName,isDraft,isPrerelease,assets`. Drafts, prereleases, non-semver tags,
missing/duplicate Unix tarballs, and mismatched SHA-256 checksums are rejected
before `--out` is touched.

Uses only the Python standard library.
"""

import argparse
import json
import re
import sys
from pathlib import Path

TARGETS = (
    ("macos", "arm", "aarch64-apple-darwin"),
    ("macos", "intel", "x86_64-apple-darwin"),
    ("linux", "arm", "aarch64-unknown-linux-gnu"),
    ("linux", "intel", "x86_64-unknown-linux-gnu"),
)
DEFAULT_REPO = "Copperpour/Copperpour"
HOMEPAGE = "https://copperpour.org"
VERSION_RE = re.compile(r"^\d+\.\d+\.\d+$")
REPO_RE = re.compile(r"^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$")
SHA256_RE = re.compile(r"^[0-9a-f]{64}$")
CHECKSUM_LINE_RE = re.compile(r"^([0-9a-fA-F]{64}) [ *](.+)$")
EXISTING_VERSION_RE = re.compile(r'^\s*version\s+"(\d+\.\d+\.\d+)"\s*$', re.MULTILINE)


def parse_version_tuple(version: str) -> tuple[int, int, int]:
    if not VERSION_RE.match(version):
        raise ValueError(f"invalid version {version!r}")
    major, minor, patch = version.split(".")
    return int(major), int(minor), int(patch)


def check_not_downgrade(existing_formula: Path, version: str) -> None:
    """Reject rendering an older version over an existing formula."""
    if not existing_formula.exists():
        return
    matches = EXISTING_VERSION_RE.findall(existing_formula.read_text(encoding="utf-8"))
    if len(matches) != 1:
        raise ValueError(
            f"{existing_formula}: expected exactly one version line (found {len(matches)})"
        )
    current = matches[0]
    if parse_version_tuple(version) < parse_version_tuple(current):
        raise ValueError(f"refusing to downgrade formula from {current} to {version}")


def archive_name(version: str, target: str) -> str:
    return f"copperpour-v{version}-{target}.tar.gz"


def parse_checksums(text: str) -> dict[str, str]:
    """Parse `sha256sum` output keyed by archive basename."""
    result: dict[str, str] = {}
    for line_no, raw in enumerate(text.splitlines(), 1):
        line = raw.strip()
        if not line:
            continue
        match = CHECKSUM_LINE_RE.match(line)
        if not match:
            raise ValueError(f"checksums line {line_no}: expected '<sha256>  <path>'")
        digest = match.group(1).lower()
        name = Path(match.group(2).strip()).name
        if name in result:
            raise ValueError(f"checksums: duplicate entry for {name}")
        result[name] = digest
    return result


def parse_asset_digest(asset: dict, name: str) -> str | None:
    raw = asset.get("digest")
    if raw is None or raw == "":
        return None
    if not isinstance(raw, str) or not raw.startswith("sha256:"):
        raise ValueError(f"{name}: unsupported digest format {raw!r}")
    digest = raw.removeprefix("sha256:")
    if not SHA256_RE.match(digest):
        raise ValueError(f"{name}: invalid sha256 digest {digest!r}")
    return digest


def resolve_checksums(
    release: dict,
    repo: str = DEFAULT_REPO,
    checksums: dict[str, str] | None = None,
) -> tuple[str, dict[str, str]]:
    """Validate release metadata and return `(version, {target: sha256})`."""
    if not REPO_RE.match(repo):
        raise ValueError(f"invalid repository name {repo!r}")
    if not isinstance(release, dict):
        raise ValueError("release JSON must be an object")

    is_draft = release.get("isDraft")
    if not isinstance(is_draft, bool) or is_draft:
        raise ValueError(f"release isDraft must be false (got {is_draft!r})")

    is_prerelease = release.get("isPrerelease")
    if not isinstance(is_prerelease, bool) or is_prerelease:
        raise ValueError(
            f"release isPrerelease must be false (got {is_prerelease!r})"
        )

    tag = release.get("tagName")
    if not isinstance(tag, str) or not tag.startswith("v"):
        raise ValueError(f"release tagName must start with 'v' (got {tag!r})")
    version = tag[1:]
    if not VERSION_RE.match(version):
        raise ValueError(
            f"release tagName {tag!r} is not a stable X.Y.Z semver tag"
        )

    assets = release.get("assets")
    if not isinstance(assets, list):
        raise ValueError("release assets must be a list")

    by_name: dict[str, dict] = {}
    for asset in assets:
        if not isinstance(asset, dict) or not isinstance(asset.get("name"), str):
            raise ValueError("every release asset must be an object with a string name")
        name = asset["name"]
        if name in by_name:
            raise ValueError(f"duplicate release asset {name!r}")
        by_name[name] = asset

    resolved: dict[str, str] = {}
    for _os_name, _arch, target in TARGETS:
        name = archive_name(version, target)
        if name not in by_name:
            raise ValueError(f"missing required release asset {name!r}")
        api_digest = parse_asset_digest(by_name[name], name)
        if api_digest is None:
            raise ValueError(f"{name}: missing sha256 digest in release metadata")
        if checksums is not None:
            if name not in checksums:
                raise ValueError(f"missing checksum entry for {name!r}")
            local_digest = checksums[name]
            if not SHA256_RE.match(local_digest):
                raise ValueError(f"{name}: invalid local sha256 {local_digest!r}")
            if local_digest != api_digest:
                raise ValueError(
                    f"{name}: checksum mismatch (local {local_digest} != release {api_digest})"
                )
            resolved[target] = local_digest
        else:
            resolved[target] = api_digest

    return version, resolved


def render_formula(version: str, checksums: dict[str, str], repo: str = DEFAULT_REPO) -> str:
    """Render the Homebrew Ruby formula text."""
    if not REPO_RE.match(repo):
        raise ValueError(f"invalid repository name {repo!r}")
    if not VERSION_RE.match(version):
        raise ValueError(f"invalid version {version!r}")

    def stanza(target: str) -> str:
        sha = checksums[target]
        if not SHA256_RE.match(sha):
            raise ValueError(f"{target}: invalid sha256 {sha!r}")
        return (
            f'      url "https://github.com/{repo}/releases/download/v#{{version}}/'
            f'copperpour-v#{{version}}-{target}.tar.gz"\n'
            f'      sha256 "{sha}"'
        )

    return (
        "class Copperpour < Formula\n"
        '  desc "AI-assisted PCB design MCP server for KiCad"\n'
        f'  homepage "{HOMEPAGE}"\n'
        f'  version "{version}"\n'
        '  license "AGPL-3.0-only"\n'
        "\n"
        "  on_macos do\n"
        "    on_arm do\n"
        f"{stanza('aarch64-apple-darwin')}\n"
        "    end\n"
        "    on_intel do\n"
        f"{stanza('x86_64-apple-darwin')}\n"
        "    end\n"
        "  end\n"
        "\n"
        "  on_linux do\n"
        "    on_arm do\n"
        f"{stanza('aarch64-unknown-linux-gnu')}\n"
        "    end\n"
        "    on_intel do\n"
        f"{stanza('x86_64-unknown-linux-gnu')}\n"
        "    end\n"
        "  end\n"
        "\n"
        "  def install\n"
        '    bin.install "copperpour"\n'
        "  end\n"
        "\n"
        "  test do\n"
        '    assert_match "copperpour #{version}", shell_output("#{bin}/copperpour --version")\n'
        "  end\n"
        "end\n"
    )


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument(
        "--release-json",
        type=Path,
        required=True,
        help="JSON from `gh release view <tag> --json tagName,isDraft,isPrerelease,assets`",
    )
    ap.add_argument("--repo", default=DEFAULT_REPO, help="owner/name repository slug")
    ap.add_argument(
        "--checksums",
        type=Path,
        help="optional sha256sum file to verify against release asset digests",
    )
    ap.add_argument(
        "--existing-formula",
        type=Path,
        help="optional existing formula path; refuses overwriting with an older version",
    )
    ap.add_argument("--out", type=Path, required=True, help="output formula path")
    args = ap.parse_args()

    try:
        release = json.loads(args.release_json.read_text(encoding="utf-8"))
        checksums = (
            parse_checksums(args.checksums.read_text(encoding="utf-8"))
            if args.checksums is not None
            else None
        )
        version, resolved = resolve_checksums(release, repo=args.repo, checksums=checksums)
        if args.existing_formula is not None:
            check_not_downgrade(args.existing_formula, version)
        content = render_formula(version, resolved, repo=args.repo)
    except (OSError, json.JSONDecodeError, ValueError) as error:
        print(f"FAIL: {error}", file=sys.stderr)
        return 1

    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(content, encoding="utf-8")
    print(f"OK: wrote {args.out} for {args.repo} v{version}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
