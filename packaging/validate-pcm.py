#!/usr/bin/env python3
"""Validate Copperpour's PCM packaging against KiCAD's addon schema.

Two modes, combinable:

  python packaging/validate-pcm.py --metadata packaging/metadata.json
      Validate a metadata.json file (template or per-OS submission metadata)
      against the vendored packages.v2 schema and KiCad's addon guidelines.

  python packaging/validate-pcm.py --zip dist/copperpour-pcm-v0.22.0-linux.zip
      Assert the PCM zip structure (metadata at root, plugin launcher,
      per-OS binary or dual-arch Linux layout, icons, install_size, download
      size) and validate the embedded metadata. A zip is either a single-binary
      per-OS package (build-pcm.sh, build-pcm.ps1) or the dual-arch Linux
      package (merge-pcm.py).

Exits non-zero on any failure. This is the gate that would have caught the
v0.1.1 install failures (#4/#8: missing author.contact) and the schema-invalid
license/sha fields found while building it.

Requires: pip install jsonschema
"""

import argparse
import json
import re
import struct
import sys
import zipfile
from pathlib import Path

import jsonschema

SCHEMA_PATH = Path(__file__).parent / "schema" / "packages.v2.schema.json"

# https://dev-docs.kicad.org/en/addons/ caps `description` at 150 characters;
# the schema allows 500, so only this check enforces it.
MAX_DESCRIPTION = 150

REQUIRED_ZIP_ENTRIES = [
    "metadata.json",
    "plugins/__init__.py",
    "plugins/plugin.json",
    "plugins/settings_launcher.py",
    "plugins/requirements.txt",
    "plugins/native_bridge.py",
    "plugins/resources/icon.png",
    "resources/icon.png",
]

# Executable formats, by the magic bytes each platform's loader requires. A
# package bundles a native binary, so its declared platform is checkable rather
# than a promise: a Windows PE in a package declaring "macos" is unrunnable.
EXECUTABLE_MAGIC = {
    "windows": [b"MZ"],
    "linux": [b"\x7fELF"],
    "macos": [
        b"\xcf\xfa\xed\xfe",  # Mach-O 64-bit, little-endian
        b"\xce\xfa\xed\xfe",  # Mach-O 32-bit, little-endian
        b"\xca\xfe\xba\xbe",  # universal ("fat") binary
        b"\xbe\xba\xfe\xca",  # universal, byte-swapped
    ],
}

# ELF64 e_machine values for the architectures bundled in the dual-arch Linux zip.
ELF_MACHINES = {
    62: "x86_64",    # EM_X86_64
    183: "aarch64",  # EM_AARCH64
}

# Per-OS PCM version offsets (alphabetical): for release X.Y.Z, each OS gets
# X.Y.(Z * 10 + offset) so KiCad's addon repository sees unique numeric versions
# per platform while preserving upgrades from earlier releases (#1712).
PCM_PLATFORMS = ("linux", "macos", "windows")
PCM_VERSION_OFFSETS = {
    "linux": 1,
    "macos": 2,
    "windows": 3,
}
RELEASE_VERSION_RE = re.compile(r"^(0|[1-9]\d{0,3})\.(0|[1-9]\d{0,3})\.(0|[1-9]\d{0,4})$")

# The dual-arch Linux package's binary directories, with pcm-launcher.sh at
# plugins/bin/copperpour (#1712; layout in docs/KICAD_INTEGRATION.md).
LINUX_ARCH_DIRS = {
    "x86_64": "plugins/bin-linux-x86_64/",
    "aarch64": "plugins/bin-linux-aarch64/",
}
SERVER_NAMES = {"windows": "copperpour.exe", "linux": "copperpour", "macos": "copperpour"}
LAUNCHER = "plugins/bin/copperpour"

# KiCad's addon repository stops downloading a package at 100 MB and asks for a
# manual review. Fail with room to spare.
MAX_DOWNLOAD_SIZE = 90_000_000

# zipfile's create_system for an entry made on Unix, whose mode KiCad applies.
ZIP_UNIX = 3

# Fields that indicate published/built package metadata rather than the bare
# repository template packaging/metadata.json.
PUBLISHED_VERSION_FIELDS = ("platforms", "download_url", "download_sha256", "download_size")


def pcm_version(release_version: str, platform: str) -> str:
    """Encode release X.Y.Z into its per-OS KiCad PCM version (patch * 10 + os)."""
    match = RELEASE_VERSION_RE.fullmatch(release_version)
    if not match:
        raise ValueError(
            f"release version {release_version!r} must be numeric major.minor.patch "
            f"(up to 4.4.5 digits without leading zeros)"
        )
    if platform not in PCM_VERSION_OFFSETS:
        raise ValueError(
            f"unsupported PCM platform {platform!r}; expected one of {list(PCM_PLATFORMS)}"
        )
    major, minor, patch = (int(part) for part in match.groups())
    return f"{major}.{minor}.{patch * 10 + PCM_VERSION_OFFSETS[platform]}"


def identify_executable(blob: bytes) -> str | None:
    """Name the platform whose loader can run `blob`, or None if unrecognized."""
    for platform, magics in EXECUTABLE_MAGIC.items():
        if any(blob.startswith(m) for m in magics):
            return platform
    return None


def identify_elf_arch(blob: bytes) -> str | None:
    """Return the Linux ELF64 CPU architecture ('x86_64' or 'aarch64'), or None."""
    if len(blob) < 20 or not blob.startswith(b"\x7fELF"):
        return None
    ei_class = blob[4]
    ei_data = blob[5]
    if ei_class != 2 or ei_data not in (1, 2):
        return None
    endian = "<" if ei_data == 1 else ">"
    (machine,) = struct.unpack_from(f"{endian}H", blob, 18)
    return ELF_MACHINES.get(machine)


def load_schema():
    return json.loads(SCHEMA_PATH.read_text(encoding="utf-8"))


def validate_metadata(meta: dict, label: str) -> list[str]:
    errors = []
    try:
        jsonschema.validate(meta, load_schema())
    except jsonschema.ValidationError as e:
        # The checks below assume the schema's shapes.
        return [f"{label}: schema violation at {e.json_path}: {e.message}"]
    description = meta["description"]
    if len(description) > MAX_DESCRIPTION:
        errors.append(
            f"{label}: description is {len(description)} characters; KiCad's "
            f"addon guidelines allow {MAX_DESCRIPTION}"
        )
    versions = meta.get("versions", [])
    seen_versions: set[str] = set()
    has_published_fields = any(
        field in v for v in versions for field in PUBLISHED_VERSION_FIELDS
    )
    seen_platforms: dict[str, str] = {}
    # Without `runtime`, PCM assumes SWIG, and KiCad 11 marks SWIG plugins
    # incompatible. The IPC action needs the API server, which `ipc` prompts for.
    for v in versions:
        ver = v["version"]
        if ver in seen_versions:
            errors.append(
                f"{label}: duplicate version {ver!r}; KiCad PCM requires unique version strings"
            )
        seen_versions.add(ver)
        runtime = v.get("runtime")
        if runtime != "ipc":
            declared = "no runtime" if runtime is None else f"runtime {runtime!r}"
            errors.append(
                f"{label}: version {ver} declares {declared}, not 'ipc'"
            )
        if has_published_fields:
            platforms = v.get("platforms")
            if not platforms:
                errors.append(
                    f"{label}: version {ver} declares no 'platforms'; published "
                    f"PCM metadata must declare one OS per entry"
                )
            elif len(platforms) != 1:
                errors.append(
                    f"{label}: version {ver} declares platforms {platforms}; "
                    f"each PCM version entry must target exactly one OS"
                )
            else:
                platform = platforms[0]
                if platform in seen_platforms:
                    errors.append(
                        f"{label}: platform {platform!r} is declared by both "
                        f"version {seen_platforms[platform]} and version {ver}"
                    )
                else:
                    seen_platforms[platform] = ver
    return errors


def validate_zip(zip_path: Path) -> list[str]:
    errors = []
    size = zip_path.stat().st_size
    if size > MAX_DOWNLOAD_SIZE:
        errors.append(
            f"{zip_path.name}: is {size} bytes; KiCad's addon repository stops "
            f"downloading at 100 MB, and this gate at {MAX_DOWNLOAD_SIZE}"
        )
    with zipfile.ZipFile(zip_path) as z:
        names = set(z.namelist())

        for entry in REQUIRED_ZIP_ENTRIES:
            if entry not in names:
                errors.append(f"{zip_path.name}: missing required entry {entry}")

        # plugin.json's entrypoint must name a file the zip carries;
        # validate_platforms checks the binaries.
        if not any(n.startswith("plugins/bin/copperpour") for n in names):
            errors.append(f"{zip_path.name}: no plugins/bin/copperpour* binary found")

        if "plugins/plugin.json" in names:
            plugin = json.loads(z.read("plugins/plugin.json"))
            for action in plugin.get("actions", []):
                ep = action.get("entrypoint", "")
                if ep and f"plugins/{ep}" not in names:
                    errors.append(
                        f"{zip_path.name}: plugin.json entrypoint '{ep}' "
                        f"not present in the zip"
                    )

        if "metadata.json" in names:
            meta = json.loads(z.read("metadata.json"))
            errors += validate_metadata(meta, f"{zip_path.name}:metadata.json")
            versions = meta.get("versions", [])
            if len(versions) != 1:
                errors.append(
                    f"{zip_path.name}: metadata.json must contain exactly one "
                    f"version entry (found {len(versions)})"
                )
            # Empty-string download fields pass nothing; they must be real or absent.
            for v in versions:
                for field in ("download_sha256", "download_url"):
                    if v.get(field) == "":
                        errors.append(
                            f"{zip_path.name}: {field} is an empty string — "
                            f"omit the field or provide a real value"
                        )

            errors += validate_platforms(z, meta, zip_path.name)
            errors += validate_install_size(z, meta, zip_path.name)

    return errors


def validate_install_size(z, meta: dict, label: str) -> list[str]:
    """Every version must state the unzipped size of every file, its own included.

    KiCad's addon repository sums the files in the zip and rejects a package
    whose install_size is more than 1024 bytes off. v0.16.0 was rejected that
    way: the build scripts summed the files before writing metadata.json (#398).
    The build writes the exact total, so anything else is a build fault.
    """
    actual = sum(info.file_size for info in z.infolist() if not info.is_dir())
    errors = []
    for v in meta.get("versions", []):
        declared = v.get("install_size")
        if declared is None:
            errors.append(
                f"{label}: version {v.get('version')} declares no install_size; "
                f"the files in the zip total {actual} bytes"
            )
        elif declared != actual:
            errors.append(
                f"{label}: version {v.get('version')} declares install_size "
                f"{declared}, but the files in the zip, metadata.json included, "
                f"total {actual} bytes"
            )
    return errors


def is_dual_arch_linux_zip(z) -> bool:
    """Whether a Linux zip uses the dual-arch layout (bin-linux-* + launcher)."""
    names = {i.filename for i in z.infolist() if not i.is_dir()}
    if any(n.startswith(tuple(LINUX_ARCH_DIRS.values())) for n in names):
        return True
    if LAUNCHER in names:
        with z.open(LAUNCHER) as f:
            if f.read(10).startswith(b"#!/bin/sh\n"):
                return True
    return False


def validate_platforms(z, meta: dict, label: str) -> list[str]:
    """Every zip must declare exactly one OS, matching the binaries it carries.

    Omitting `platforms` means "all platforms" to KiCAD's PCM, which is never
    true of a package that bundles native binaries. Multi-OS zips were retired
    in favor of per-OS zips (#1712).
    """
    errors = []
    for v in meta.get("versions", []):
        declared = v.get("platforms")
        if not declared:
            errors.append(
                f"{label}: version {v.get('version')} declares no 'platforms' — "
                f"PCM would offer this native package to every OS. Declare the "
                f"platform its binaries are built for."
            )
            continue
        if len(declared) != 1:
            errors.append(
                f"{label}: version {v.get('version')} declares platforms {declared}; "
                f"each PCM zip must declare a single platform"
            )
            continue
        platform = declared[0]
        if platform == "linux" and is_dual_arch_linux_zip(z):
            errors += validate_linux_dual_arch(z, v.get("version"), label)
        else:
            errors += validate_single_platform_binaries(z, platform, v.get("version"), label)
    return errors


def validate_single_platform_binaries(z, platform: str, version, label: str) -> list[str]:
    """A single-binary per-OS zip puts its server directly in plugins/bin/."""
    errors = []
    infos = {i.filename: i for i in z.infolist() if not i.is_dir()}
    prefix = "plugins/bin/"
    for name in sorted(infos):
        in_bin = name.startswith(("plugins/bin/", "plugins/bin-"))
        if in_bin and not (name.startswith(prefix) and "/" not in name[len(prefix):]):
            errors.append(f"{label}: {name} is not in a binary directory version {version} uses")
    files = sorted(
        n for n in infos if n.startswith(prefix) and "/" not in n[len(prefix):]
    )
    server = prefix + SERVER_NAMES[platform]
    if server not in infos:
        errors.append(f"{label}: version {version} declares {platform} but has no {server}")
    for name in files:
        with z.open(name) as f:
            actual = identify_executable(f.read(4))
        if actual != platform:
            found = "not a recognized executable" if actual is None else f"a {actual} executable"
            errors.append(
                f"{label}: {name} is {found}, but version {version} "
                f"puts it with the {platform} binaries"
            )
        elif platform != "windows" and not stored_executable(infos[name]):
            errors.append(f"{label}: {name} is not stored executable")
    return errors


def validate_linux_dual_arch(z, version, label: str) -> list[str]:
    """Dual-arch Linux zip: bin-linux-{x86_64,aarch64}/copperpour + POSIX launcher."""
    errors = []
    infos = {i.filename: i for i in z.infolist() if not i.is_dir()}
    allowed_prefixes = tuple(LINUX_ARCH_DIRS.values())
    for name in sorted(infos):
        in_bin = name.startswith(("plugins/bin/", "plugins/bin-"))
        if not in_bin:
            continue
        if name == LAUNCHER:
            continue
        if not any(
            name.startswith(prefix) and "/" not in name[len(prefix):]
            for prefix in allowed_prefixes
        ):
            errors.append(f"{label}: {name} is not in a binary directory version {version} uses")

    for arch, prefix in LINUX_ARCH_DIRS.items():
        files = sorted(
            n for n in infos if n.startswith(prefix) and "/" not in n[len(prefix):]
        )
        server = prefix + SERVER_NAMES["linux"]
        if server not in infos:
            errors.append(
                f"{label}: version {version} dual-arch Linux package has no {server}"
            )
        for name in files:
            with z.open(name) as f:
                header = f.read(20)
            actual_os = identify_executable(header)
            if actual_os != "linux":
                found = (
                    "not a recognized executable"
                    if actual_os is None
                    else f"a {actual_os} executable"
                )
                errors.append(
                    f"{label}: {name} is {found}, but version {version} "
                    f"puts it with the linux {arch} binaries"
                )
                continue
            actual_arch = identify_elf_arch(header)
            if actual_arch != arch:
                found = (
                    "an unrecognized ELF architecture"
                    if actual_arch is None
                    else f"a {actual_arch} ELF executable"
                )
                errors.append(
                    f"{label}: {name} is {found}, expected {arch}"
                )
            elif not stored_executable(infos[name]):
                errors.append(f"{label}: {name} is not stored executable")

    # An exec-runtime dual-arch zip must point at the POSIX launcher;
    # a python-runtime zip dispatches to the native binary in Python.
    plugin = json.loads(z.read("plugins/plugin.json")) if "plugins/plugin.json" in infos else {}
    if plugin.get("runtime", {}).get("type") == "exec":
        for action in plugin.get("actions", []):
            if action.get("entrypoint") != LAUNCHER.removeprefix("plugins/"):
                errors.append(
                    f"{label}: plugin.json entrypoint {action.get('entrypoint')!r} is not "
                    f"the launcher {LAUNCHER.removeprefix('plugins/')!r}"
                )
    launcher = infos.get(LAUNCHER)
    if launcher is None:
        errors.append(f"{label}: version {version} dual-arch Linux package has no {LAUNCHER}")
    elif not z.read(LAUNCHER).startswith(b"#!/bin/sh\n"):
        errors.append(f"{label}: {LAUNCHER} is not the POSIX launcher")
    elif not stored_executable(launcher):
        errors.append(f"{label}: {LAUNCHER} is not stored executable")
    return errors


def stored_executable(info: zipfile.ZipInfo) -> bool:
    """Whether KiCad's PCM installs this entry with an exec bit."""
    return info.create_system == ZIP_UNIX and bool((info.external_attr >> 16) & 0o111)


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--metadata", type=Path, help="metadata.json to validate")
    ap.add_argument("--zip", type=Path, help="PCM zip to validate")
    args = ap.parse_args()

    if not args.metadata and not args.zip:
        ap.error("provide --metadata and/or --zip")

    errors: list[str] = []
    if args.metadata:
        meta = json.loads(args.metadata.read_text(encoding="utf-8"))
        errors += validate_metadata(meta, str(args.metadata))
    if args.zip:
        errors += validate_zip(args.zip)

    if errors:
        for e in errors:
            print(f"FAIL: {e}", file=sys.stderr)
        return 1

    checked = " and ".join(
        str(p) for p in (args.metadata, args.zip) if p is not None
    )
    print(f"OK: {checked} passed PCM validation")
    return 0


if __name__ == "__main__":
    sys.exit(main())
