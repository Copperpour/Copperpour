#!/usr/bin/env python3
"""Render and validate Copperpour's Official MCP Registry server.json.

Subcommands:

  python packaging/mcp-registry-server.py validate --template packaging/mcp-server.json
      Validate the checked-in template against the vendored official MCP
      Registry schema (2025-12-11) and Copperpour's packaging invariants.

  python packaging/mcp-registry-server.py validate --server dist/server.json \
      [--expected-version X.Y.Z] [--repo Copperpour/Copperpour]
      Validate a rendered server.json including all four platform MCPB entries.

  python packaging/mcp-registry-server.py render --version X.Y.Z \
      [--repo Copperpour/Copperpour] --out dist/server.json \
      dist/copperpour-vX.Y.Z-windows-x86_64.mcpb \
      dist/copperpour-vX.Y.Z-macos-universal.mcpb \
      dist/copperpour-vX.Y.Z-linux-x86_64.mcpb \
      dist/copperpour-vX.Y.Z-linux-aarch64.mcpb
      Validate the four built .mcpb bundles, compute their SHA-256 digests,
      and atomically write a validated server.json.

  python packaging/mcp-registry-server.py from-release \
      --release-json release.json --bundles-dir mcpb \
      [--repo Copperpour/Copperpour] --out server.json
      Validate a published GitHub Release's metadata (non-draft,
      non-prerelease, stable semver tag vX.Y.Z), cross-check the four
      downloaded .mcpb assets against GitHub Release API digests and MCPB
      bundle validation, and atomically write a validated server.json.

Exits non-zero on any failure without modifying --out.
Requires: pip install jsonschema
"""

from __future__ import annotations

import argparse
import copy
import hashlib
import importlib.util
import json
import os
import re
import sys
import tempfile
import zipfile
from pathlib import Path

import jsonschema

PACKAGING = Path(__file__).resolve().parent
TEMPLATE_PATH = PACKAGING / "mcp-server.json"
SCHEMA_PATH = PACKAGING / "schema" / "mcp-server-2025-12-11.schema.json"

SCHEMA_URL = "https://static.modelcontextprotocol.io/schemas/2025-12-11/server.schema.json"
# Official MCP Registry GitHub OIDC matches `repository_owner` case-sensitively
# (modelcontextprotocol/registry#689), so the namespace keeps the org's exact
# GitHub login casing (`Copperpour`).
SERVER_NAME = "io.github.Copperpour/copperpour"
SERVER_TITLE = "Copperpour"
DEFAULT_REPO = "Copperpour/Copperpour"
CANONICAL_REPO_URL = "https://github.com/Copperpour/Copperpour"
CANONICAL_REPO_ID = "1430729321"
MAX_SUBMISSION_BYTES = 131_072

VERSION_RE = re.compile(r"\A(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\Z")
REPO_RE = re.compile(r"\A[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+\Z")
SHA256_RE = re.compile(r"\A[0-9a-f]{64}\Z")
TOOL_COUNT_RE = re.compile(r"\d+\+?(\s+[\w-]+)?\s+tool", re.IGNORECASE)

# Ordered list of (artifact_suffix, mcpb_platform, expected_elf_arch_or_none).
EXPECTED_BUNDLES: tuple[tuple[str, str, str | None], ...] = (
    ("windows-x86_64", "win32", None),
    ("macos-universal", "darwin", None),
    ("linux-x86_64", "linux", "x86_64"),
    ("linux-aarch64", "linux", "aarch64"),
)


def _load_sibling(name: str, filename: str):
    spec = importlib.util.spec_from_file_location(name, PACKAGING / filename)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


validate_mcpb = _load_sibling("validate_mcpb", "validate-mcpb.py")
validate_pcm = _load_sibling("validate_pcm", "validate-pcm.py")


def load_schema() -> dict:
    return json.loads(SCHEMA_PATH.read_text(encoding="utf-8"))


def bundle_filename(version: str, suffix: str) -> str:
    return f"copperpour-v{version}-{suffix}.mcpb"


def bundle_download_url(repo: str, version: str, suffix: str) -> str:
    return (
        f"https://github.com/{repo}/releases/download/v{version}/"
        f"{bundle_filename(version, suffix)}"
    )


def sha256_file(path: Path) -> str:
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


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


def _validate_bundle_for_slot(
    bundle_path: Path,
    version: str,
    expected_platform: str,
    expected_elf_arch: str | None,
) -> list[str]:
    errors, manifest = validate_mcpb.validate_bundle(bundle_path, expected_version=version)
    if errors or manifest is None:
        return errors

    declared_platform = manifest["compatibility"]["platforms"][0]
    if declared_platform != expected_platform:
        return [
            f"{bundle_path.name}: declares platform {declared_platform!r}, "
            f"expected {expected_platform!r}"
        ]

    if expected_elf_arch is not None:
        entry_point = manifest["server"]["entry_point"]
        with zipfile.ZipFile(bundle_path) as z:
            with z.open(entry_point) as f:
                header = f.read(20)
        actual_arch = validate_pcm.identify_elf_arch(header)
        if actual_arch != expected_elf_arch:
            found = "an unrecognized ELF binary" if actual_arch is None else f"a {actual_arch} ELF binary"
            return [
                f"{bundle_path.name}: {entry_point} is {found}, "
                f"expected {expected_elf_arch!r}"
            ]

    return []


def validate_server_json(
    doc: dict,
    label: str,
    *,
    require_packages: bool,
    expected_version: str | None = None,
    expected_repo: str = DEFAULT_REPO,
) -> list[str]:
    if not isinstance(doc, dict):
        return [f"{label}: server.json must be a JSON object"]
    if not REPO_RE.match(expected_repo):
        return [f"{label}: invalid expected repository slug {expected_repo!r}"]

    errors: list[str] = []
    validator = jsonschema.Draft7Validator(
        load_schema(), format_checker=jsonschema.FormatChecker()
    )
    schema_errors = sorted(validator.iter_errors(doc), key=lambda e: list(e.absolute_path))
    if schema_errors:
        return [
            f"{label}: schema violation at {e.json_path}: {e.message}"
            for e in schema_errors
        ]

    compact_size = len(json.dumps(doc, separators=(",", ":"), ensure_ascii=False).encode("utf-8"))
    if compact_size > MAX_SUBMISSION_BYTES:
        errors.append(
            f"{label}: compact JSON is {compact_size} bytes, exceeding the "
            f"{MAX_SUBMISSION_BYTES}-byte registry limit"
        )

    if doc.get("$schema") != SCHEMA_URL:
        errors.append(f"{label}: $schema must be {SCHEMA_URL!r} (got {doc.get('$schema')!r})")
    if doc.get("name") != SERVER_NAME:
        errors.append(f"{label}: name must be {SERVER_NAME!r} (got {doc.get('name')!r})")
    if doc.get("title") != SERVER_TITLE:
        errors.append(f"{label}: title must be {SERVER_TITLE!r} (got {doc.get('title')!r})")

    description = doc.get("description", "")
    if TOOL_COUNT_RE.search(description):
        errors.append(
            f"{label}: description must not hardcode tool or toolset counts ({description!r})"
        )

    version = doc.get("version", "")
    if not VERSION_RE.match(version):
        errors.append(f"{label}: version must be stable X.Y.Z semver (got {version!r})")
    if expected_version is not None and version != expected_version:
        errors.append(f"{label}: version is {version!r}, expected {expected_version!r}")

    website_url = doc.get("websiteUrl", "")
    if not website_url.startswith("https://"):
        errors.append(f"{label}: websiteUrl must use https:// (got {website_url!r})")

    icons = doc.get("icons") or []
    for idx, icon in enumerate(icons):
        src = icon.get("src", "")
        if not src.startswith("https://"):
            errors.append(f"{label}: icons[{idx}].src must use https:// (got {src!r})")

    repo_meta = doc.get("repository")
    if not isinstance(repo_meta, dict):
        errors.append(f"{label}: repository metadata is required")
    else:
        if repo_meta.get("url") != CANONICAL_REPO_URL:
            errors.append(
                f"{label}: repository.url must be {CANONICAL_REPO_URL!r} "
                f"(got {repo_meta.get('url')!r})"
            )
        if repo_meta.get("source") != "github":
            errors.append(
                f"{label}: repository.source must be 'github' "
                f"(got {repo_meta.get('source')!r})"
            )
        if repo_meta.get("id") != CANONICAL_REPO_ID:
            errors.append(
                f"{label}: repository.id must be {CANONICAL_REPO_ID!r} "
                f"(got {repo_meta.get('id')!r})"
            )

    packages = doc.get("packages")
    if not require_packages:
        if packages is not None:
            errors.append(
                f"{label}: template must not hardcode packages (computed at release time)"
            )
        return errors

    if not isinstance(packages, list) or len(packages) != len(EXPECTED_BUNDLES):
        got_len = 0 if not isinstance(packages, list) else len(packages)
        errors.append(
            f"{label}: expected {len(EXPECTED_BUNDLES)} MCPB packages (got {got_len})"
        )
        return errors

    expected_urls = [
        bundle_download_url(expected_repo, version, suffix)
        for suffix, _platform, _arch in EXPECTED_BUNDLES
    ]
    seen_urls: set[str] = set()
    for idx, (pkg, expected_url) in enumerate(zip(packages, expected_urls)):
        prefix = f"{label}: packages[{idx}]"
        if pkg.get("registryType") != "mcpb":
            errors.append(
                f"{prefix}: registryType must be 'mcpb' (got {pkg.get('registryType')!r})"
            )
        if "registryBaseUrl" in pkg:
            errors.append(f"{prefix}: MCPB packages must not set registryBaseUrl")
        identifier = pkg.get("identifier", "")
        if identifier in seen_urls:
            errors.append(f"{prefix}: duplicate package identifier {identifier!r}")
        seen_urls.add(identifier)
        if identifier != expected_url:
            errors.append(
                f"{prefix}: identifier is {identifier!r}, expected {expected_url!r}"
            )
        file_sha = pkg.get("fileSha256")
        if not isinstance(file_sha, str) or not SHA256_RE.match(file_sha):
            errors.append(f"{prefix}: invalid or missing fileSha256 {file_sha!r}")
        transport = pkg.get("transport")
        if transport != {"type": "stdio"}:
            errors.append(
                f"{prefix}: transport must be {{'type': 'stdio'}} (got {transport!r})"
            )

    return errors


def render_from_bundles(
    template: dict,
    bundles: list[Path],
    version: str,
    repo: str = DEFAULT_REPO,
) -> dict:
    if not REPO_RE.match(repo):
        raise ValueError(f"invalid repository name {repo!r}")
    if not VERSION_RE.match(version):
        raise ValueError(f"version must be stable X.Y.Z semver (got {version!r})")

    template_errors = validate_server_json(
        template, "template", require_packages=False, expected_repo=repo
    )
    if template_errors:
        raise ValueError("; ".join(template_errors))

    expected_by_name = {
        bundle_filename(version, suffix): (suffix, platform, elf_arch)
        for suffix, platform, elf_arch in EXPECTED_BUNDLES
    }

    by_suffix: dict[str, Path] = {}
    for bundle_path in bundles:
        if not bundle_path.is_file():
            raise ValueError(f"{bundle_path}: file not found")
        if bundle_path.name not in expected_by_name:
            raise ValueError(
                f"{bundle_path.name}: unexpected bundle filename for version {version!r}"
            )
        suffix, platform, elf_arch = expected_by_name[bundle_path.name]
        if suffix in by_suffix:
            raise ValueError(f"{bundle_path.name}: duplicate bundle for {suffix}")
        bundle_errors = _validate_bundle_for_slot(bundle_path, version, platform, elf_arch)
        if bundle_errors:
            raise ValueError("; ".join(bundle_errors))
        by_suffix[suffix] = bundle_path

    missing = [
        bundle_filename(version, suffix)
        for suffix, _platform, _arch in EXPECTED_BUNDLES
        if suffix not in by_suffix
    ]
    if missing:
        raise ValueError(f"missing required MCPB bundles: {', '.join(missing)}")

    doc = copy.deepcopy(template)
    doc["version"] = version
    doc["packages"] = [
        {
            "registryType": "mcpb",
            "identifier": bundle_download_url(repo, version, suffix),
            "fileSha256": sha256_file(by_suffix[suffix]),
            "transport": {"type": "stdio"},
        }
        for suffix, _platform, _arch in EXPECTED_BUNDLES
    ]

    validation_errors = validate_server_json(
        doc,
        "server.json",
        require_packages=True,
        expected_version=version,
        expected_repo=repo,
    )
    if validation_errors:
        raise ValueError("; ".join(validation_errors))
    return doc


def render_from_release(
    template: dict,
    release: dict,
    bundles_dir: Path,
    repo: str = DEFAULT_REPO,
) -> dict:
    if not REPO_RE.match(repo):
        raise ValueError(f"invalid repository name {repo!r}")
    if not isinstance(release, dict):
        raise ValueError("release JSON must be an object")

    is_draft = release.get("isDraft")
    if not isinstance(is_draft, bool) or is_draft:
        raise ValueError(f"release isDraft must be false (got {is_draft!r})")

    is_prerelease = release.get("isPrerelease")
    if not isinstance(is_prerelease, bool) or is_prerelease:
        raise ValueError(f"release isPrerelease must be false (got {is_prerelease!r})")

    tag = release.get("tagName")
    if not isinstance(tag, str) or not tag.startswith("v"):
        raise ValueError(f"release tagName must start with 'v' (got {tag!r})")
    version = tag[1:]
    if not VERSION_RE.match(version):
        raise ValueError(f"release tagName {tag!r} is not a stable X.Y.Z semver tag")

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

    bundle_paths: list[Path] = []
    for suffix, _platform, _arch in EXPECTED_BUNDLES:
        name = bundle_filename(version, suffix)
        if name not in by_name:
            raise ValueError(f"missing required release asset {name!r}")
        api_digest = parse_asset_digest(by_name[name], name)
        if api_digest is None:
            raise ValueError(f"{name}: missing sha256 digest in release metadata")
        local_path = bundles_dir / name
        if not local_path.is_file():
            raise ValueError(f"missing downloaded bundle {local_path}")
        local_digest = sha256_file(local_path)
        if local_digest != api_digest:
            raise ValueError(
                f"{name}: checksum mismatch (local {local_digest} != release {api_digest})"
            )
        bundle_paths.append(local_path)

    return render_from_bundles(template, bundle_paths, version, repo=repo)


def write_json_atomic(out_path: Path, doc: dict) -> None:
    out_path.parent.mkdir(parents=True, exist_ok=True)
    payload = (json.dumps(doc, indent=2) + "\n").encode("utf-8")
    fd, tmp_name = tempfile.mkstemp(
        prefix=".copperpour-server-json-", suffix=".tmp", dir=out_path.parent
    )
    os.close(fd)
    tmp_path = Path(tmp_name)
    try:
        tmp_path.write_bytes(payload)
        os.replace(tmp_path, out_path)
    except BaseException:
        tmp_path.unlink(missing_ok=True)
        raise


def _cmd_validate(args: argparse.Namespace) -> int:
    if not args.template and not args.server:
        print("FAIL: provide --template and/or --server", file=sys.stderr)
        return 2
    errors: list[str] = []
    if args.template is not None:
        try:
            tmpl = json.loads(args.template.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError) as e:
            errors.append(f"{args.template}: {e}")
        else:
            errors.extend(
                validate_server_json(
                    tmpl,
                    str(args.template),
                    require_packages=False,
                    expected_repo=args.repo,
                )
            )
    if args.server is not None:
        try:
            doc = json.loads(args.server.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError) as e:
            errors.append(f"{args.server}: {e}")
        else:
            errors.extend(
                validate_server_json(
                    doc,
                    str(args.server),
                    require_packages=True,
                    expected_version=args.expected_version,
                    expected_repo=args.repo,
                )
            )
    if errors:
        for e in errors:
            print(f"FAIL: {e}", file=sys.stderr)
        return 1
    checked = " and ".join(str(p) for p in (args.template, args.server) if p is not None)
    print(f"OK: {checked} passed MCP Registry server.json validation")
    return 0


def _cmd_render(args: argparse.Namespace) -> int:
    try:
        template = json.loads(args.template.read_text(encoding="utf-8"))
        doc = render_from_bundles(
            template, args.bundles, args.version.removeprefix("v"), repo=args.repo
        )
        write_json_atomic(args.out, doc)
    except (OSError, json.JSONDecodeError, ValueError) as e:
        print(f"FAIL: {e}", file=sys.stderr)
        return 1
    print(f"OK: wrote {args.out} for {doc['name']} v{doc['version']}")
    return 0


def _cmd_from_release(args: argparse.Namespace) -> int:
    try:
        template = json.loads(args.template.read_text(encoding="utf-8"))
        release = json.loads(args.release_json.read_text(encoding="utf-8"))
        doc = render_from_release(template, release, args.bundles_dir, repo=args.repo)
        write_json_atomic(args.out, doc)
    except (OSError, json.JSONDecodeError, ValueError) as e:
        print(f"FAIL: {e}", file=sys.stderr)
        return 1
    print(f"OK: wrote {args.out} for {doc['name']} v{doc['version']} from release")
    return 0


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(
        description="Render and validate Copperpour's Official MCP Registry server.json."
    )
    sub = ap.add_subparsers(dest="command", required=True)

    p_val = sub.add_parser("validate", help="Validate template and/or rendered server.json")
    p_val.add_argument("--template", type=Path, help="Template mcp-server.json to validate")
    p_val.add_argument("--server", type=Path, help="Rendered server.json to validate")
    p_val.add_argument("--expected-version", help="Assert rendered version equals X.Y.Z")
    p_val.add_argument("--repo", default=DEFAULT_REPO, help="Expected owner/repo slug")
    p_val.set_defaults(func=_cmd_validate)

    p_ren = sub.add_parser("render", help="Render server.json from built .mcpb bundles")
    p_ren.add_argument("--template", type=Path, default=TEMPLATE_PATH)
    p_ren.add_argument("--version", required=True, help="Release version X.Y.Z")
    p_ren.add_argument("--repo", default=DEFAULT_REPO, help="GitHub owner/repo slug")
    p_ren.add_argument("--out", type=Path, required=True, help="Output server.json path")
    p_ren.add_argument("bundles", type=Path, nargs="+", help="Built .mcpb bundle files")
    p_ren.set_defaults(func=_cmd_render)

    p_rel = sub.add_parser(
        "from-release",
        help="Render server.json from GitHub Release JSON and downloaded .mcpb bundles",
    )
    p_rel.add_argument("--template", type=Path, default=TEMPLATE_PATH)
    p_rel.add_argument(
        "--release-json",
        type=Path,
        required=True,
        help="JSON from `gh release view <tag> --json tagName,isDraft,isPrerelease,assets`",
    )
    p_rel.add_argument(
        "--bundles-dir",
        type=Path,
        required=True,
        help="Directory containing downloaded .mcpb assets",
    )
    p_rel.add_argument("--repo", default=DEFAULT_REPO, help="GitHub owner/repo slug")
    p_rel.add_argument("--out", type=Path, required=True, help="Output server.json path")
    p_rel.set_defaults(func=_cmd_from_release)

    args = ap.parse_args(argv)
    return args.func(args)


if __name__ == "__main__":
    sys.exit(main())
