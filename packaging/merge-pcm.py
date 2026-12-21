#!/usr/bin/env python3
"""Merge the Linux x86_64 and aarch64 PCM zips into one dual-arch Linux zip.

  python packaging/merge-pcm.py --version X.Y.Z --out merged \\
      dist/copperpour-pcm-vX.Y.Z-linux.zip dist/copperpour-pcm-vX.Y.Z-linux-aarch64.zip

KiCad PCM's `platforms` enum has no CPU architecture dimension (`linux`,
`macos`, `windows` only), so Linux ships one dual-arch package for both
x86_64 and aarch64 (#1712):

  plugins/bin/copperpour                  pcm-launcher.sh, dispatches by uname -m
  plugins/bin-linux-x86_64/copperpour     Linux x86_64 server
  plugins/bin-linux-aarch64/copperpour    Linux aarch64 server

Everything outside `plugins/bin/` must match between both input zips (line
endings normalized). The merged zip keeps the Linux encoded PCM version
(`patch * 10 + 1`) and `platforms: ["linux"]`, and is written to
`<out>/copperpour-pcm-v<version>-linux.zip`.

Requires: pip install jsonschema
"""

import argparse
import copy
import hashlib
import importlib.util
import json
import sys
import zipfile
from pathlib import Path

PACKAGING = Path(__file__).resolve().parent

_spec = importlib.util.spec_from_file_location(
    "validate_pcm", PACKAGING / "validate-pcm.py"
)
validate_pcm = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(validate_pcm)

ARCHS = tuple(sorted(validate_pcm.LINUX_ARCH_DIRS))
BIN = "plugins/bin/"
# Fixed, so a merge of the same inputs by the same Python and zlib gives the
# same zip. Another zlib may compress differently: hash the zip you publish.
DATE_TIME = (1980, 1, 1, 0, 0, 0)


class MergeError(Exception):
    pass


def read_linux_zip(path: Path) -> tuple[str, dict, dict[str, bytes]]:
    """Return (arch, metadata, every other file) for one single-arch Linux zip."""
    with zipfile.ZipFile(path) as z:
        files = {i.filename: z.read(i) for i in z.infolist() if not i.is_dir()}
    meta = json.loads(files.pop("metadata.json"))
    platforms = meta["versions"][0].get("platforms", [])
    if len(meta["versions"]) != 1 or platforms != ["linux"]:
        raise MergeError(
            f"{path.name}: declares platforms {platforms}, not ['linux']"
        )
    if any(name.startswith("plugins/bin-") for name in files):
        raise MergeError(f"{path.name}: is already a multi-directory package")
    binaries = sorted(
        (name, data)
        for name, data in files.items()
        if name.startswith(BIN) and "/" not in name[len(BIN):]
    )
    if not binaries:
        raise MergeError(f"{path.name}: contains no binaries in {BIN}")
    detected: str | None = None
    for name, data in binaries:
        arch = validate_pcm.identify_elf_arch(data)
        if arch is None:
            raise MergeError(
                f"{path.name}: {name} is not a recognized Linux x86_64 or aarch64 ELF binary"
            )
        if detected is not None and arch != detected:
            raise MergeError(
                f"{path.name}: mixes {detected} and {arch} binaries in {BIN}"
            )
        detected = arch
    return detected, meta, files


def comparable(meta: dict) -> dict:
    """The metadata with install_size (which varies by binary size) removed."""
    meta = copy.deepcopy(meta)
    meta["versions"][0].pop("install_size", None)
    return meta


def shared_files(files: dict[str, bytes]) -> dict:
    """Everything outside plugins/bin/ must agree between both Linux zips."""
    shared = {
        n: b.replace(b"\r\n", b"\n") for n, b in files.items() if not n.startswith(BIN)
    }
    plugin = json.loads(shared.pop("plugins/plugin.json"))
    shared["plugins/plugin.json"] = plugin
    return shared


def merge(zips: list[Path], version: str) -> tuple[dict, dict[str, tuple[bytes, bool]]]:
    """Return merged metadata and files, each file paired with its exec flag."""
    try:
        expected_pcm_version = validate_pcm.pcm_version(version, "linux")
    except ValueError as e:
        raise MergeError(str(e)) from e

    packages = {}
    for path in zips:
        arch, meta, files = read_linux_zip(path)
        if arch in packages:
            raise MergeError(f"{path.name}: a second linux-{arch} package")
        actual_version = meta["versions"][0].get("version")
        if actual_version != expected_pcm_version:
            raise MergeError(
                f"{path.name}: version {actual_version!r} is not "
                f"{expected_pcm_version!r} (expected for Linux release {version!r})"
            )
        packages[arch] = (path, meta, files)

    if sorted(packages) != list(ARCHS):
        raise MergeError(
            f"got Linux packages for {sorted(packages)}; the merge needs one each for "
            f"{list(ARCHS)}"
        )

    base_path, meta, base_files = packages["x86_64"]
    ours = shared_files(base_files)
    other_path, other_meta, other_files = packages["aarch64"]
    if comparable(other_meta) != comparable(meta):
        raise MergeError(f"{other_path.name}: metadata differs from {base_path.name}")
    theirs = shared_files(other_files)
    if theirs != ours:
        differ = sorted(
            n for n in ours.keys() | theirs.keys() if ours.get(n) != theirs.get(n)
        )
        raise MergeError(f"{other_path.name}: differs from {base_path.name} in {differ}")

    out = {n: (b, False) for n, b in base_files.items() if not n.startswith(BIN)}
    for arch in ARCHS:
        prefix = validate_pcm.LINUX_ARCH_DIRS[arch]
        for name, data in packages[arch][2].items():
            if name.startswith(BIN):
                out[prefix + name[len(BIN):]] = (data, True)
    out[validate_pcm.LAUNCHER] = ((PACKAGING / "pcm-launcher.sh").read_bytes(), True)

    meta = copy.deepcopy(meta)
    meta["versions"][0]["version"] = expected_pcm_version
    meta["versions"][0]["platforms"] = ["linux"]
    return meta, out


def metadata_blob(meta: dict, files: dict[str, tuple[bytes, bool]]) -> bytes:
    """metadata.json, its install_size the unzipped total, its own size included."""
    others = sum(len(data) for data, _ in files.values())
    total = others
    for _ in range(8):
        meta["versions"][0]["install_size"] = total
        blob = (json.dumps(meta, indent=2) + "\n").encode()
        if others + len(blob) == total:
            return blob
        total = others + len(blob)
    raise MergeError("install_size did not settle")


def write_zip(path: Path, blob: bytes, files: dict[str, tuple[bytes, bool]]) -> None:
    def entry(name: str, executable: bool) -> zipfile.ZipInfo:
        info = zipfile.ZipInfo(name, DATE_TIME)
        info.create_system = validate_pcm.ZIP_UNIX
        info.external_attr = (0o100755 if executable else 0o100644) << 16
        info.compress_type = zipfile.ZIP_DEFLATED
        return info

    with zipfile.ZipFile(path, "w") as z:
        z.writestr(entry("metadata.json", False), blob, compresslevel=9)
        for name in sorted(files):
            data, executable = files[name]
            z.writestr(entry(name, executable), data, compresslevel=9)


def fail(errors: list[str]) -> int:
    for e in errors:
        print(f"FAIL: {e}", file=sys.stderr)
    return 1


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--version", required=True, help="release version X.Y.Z, without a v")
    ap.add_argument("--out", type=Path, required=True, help="directory for the merged Linux zip")
    ap.add_argument("zips", type=Path, nargs="+")
    args = ap.parse_args()

    errors: list[str] = []
    for z in args.zips:
        errors += validate_pcm.validate_zip(z) if z.is_file() else [f"{z}: no such file"]
    if errors:
        return fail(errors)
    try:
        meta, files = merge(args.zips, args.version)
        blob = metadata_blob(meta, files)
    except MergeError as e:
        return fail([str(e)])

    args.out.mkdir(parents=True, exist_ok=True)
    path = args.out / f"copperpour-pcm-v{args.version}-linux.zip"
    partial = path.with_name(path.name + ".partial")
    write_zip(partial, blob, files)
    errors = validate_pcm.validate_zip(partial)
    if errors:
        partial.unlink()
        return fail(errors)
    partial.replace(path)

    with path.open("rb") as f:
        sha = hashlib.file_digest(f, "sha256").hexdigest()
    print(f"PCM package: {path}")
    print(f"  pcm_version:     {meta['versions'][0]['version']}")
    print(f"  download_size:   {path.stat().st_size}")
    print(f"  install_size:    {meta['versions'][0]['install_size']}")
    print(f"  download_sha256: {sha}")
    print(f"  platforms:       {meta['versions'][0]['platforms']}")
    print(f"  architectures:   {list(ARCHS)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
