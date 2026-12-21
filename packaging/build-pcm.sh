#!/usr/bin/env bash
# Assemble the KiCAD PCM plugin package for Copperpour (macOS/Linux port of build-pcm.ps1).
#
# Produces a zip laid out the way KiCAD's Plugin and Content Manager expects for
# "Install from File" and for kicad-addons repository submission:
#
#   metadata.json                 PCM package manifest (per-OS PCM version stamped in)
#   plugins/                      installed into KiCAD's scripting/plugins dir
#     __init__.py                 KiCad 10 native bridge bootstrap
#     plugin.json                 KiCAD 10 IPC plugin manifest
#     settings_launcher.py        IPC launcher for Copperpour Settings
#     requirements.txt            dependency manifest for KiCad's Python loader
#     native_bridge.py            authenticated KiCad 10 native Specctra bridge
#     resources/icon.png          toolbar icon (referenced by plugin.json)
#     bin/copperpour              the MCP server binary
#   resources/
#     icon.png                    icon shown in the PCM dialog
#
# Each OS publishes its own PCM zip with a unique encoded PCM version
# (patch * 10 + os: 1=linux, 2=macos, 3=windows; #1712) while keeping the
# release tag vX.Y.Z in zip filenames and download URLs. On Linux, merge-pcm.py
# combines the linux (x86_64) and linux-aarch64 zips into one dual-arch
# copperpour-pcm-v<version>-linux.zip.
#
# Usage:
#   packaging/build-pcm.sh [--version X.Y.Z] [--binary PATH]
#                          [--platform macos|linux|linux-aarch64] [--out DIR]
#
# Defaults: version from Cargo.toml, binary target/release/copperpour, platform
# from the host, output dist/.
# Prints the zip path, encoded PCM version, size, and SHA256.
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
bin_name="copperpour"

version=""
binary="$repo_root/target/release/$bin_name"
platform=""
out_dir="$repo_root/dist"

usage() {
    cat >&2 <<'EOF'
Usage: packaging/build-pcm.sh [--version X.Y.Z] [--binary PATH]
                              [--platform macos|linux|linux-aarch64] [--out DIR]

Assembles the KiCAD PCM plugin zip (macOS/Linux port of build-pcm.ps1).
Defaults: version from Cargo.toml, binary target/release/copperpour, platform from
the host, output dist/.
EOF
}

while [ $# -gt 0 ]; do
    case "$1" in
        --version) version="${2:?--version needs a value}"; shift 2;;
        --binary)  binary="${2:?--binary needs a value}";   shift 2;;
        --viewer) echo "--viewer was retired: the browser viewer is embedded in copperpour; remove this argument" >&2; exit 2;;
        --platform) platform="${2:?--platform needs a value}"; shift 2;;
        --out)     out_dir="${2:?--out needs a value}";     shift 2;;
        -h|--help) usage; exit 0;;
        *) echo "Unknown argument: $1" >&2; usage; exit 2;;
    esac
done

# Default version = workspace version from Cargo.toml
if [ -z "$version" ]; then
    version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$repo_root/Cargo.toml" | head -1)"
fi
[ -n "$version" ] || { echo "Could not determine version; pass --version" >&2; exit 1; }

# Default platform = the host we're packaging on. The zip name is the only
# CPU discriminator, so an arm64 Linux host defaults to its own package.
if [ -z "$platform" ]; then
    case "$(uname -s)" in
        Darwin) platform="macos";;
        Linux)
            case "$(uname -m)" in
                aarch64|arm64) platform="linux-aarch64";;
                *) platform="linux";;
            esac
            ;;
        *) echo "Cannot infer platform from $(uname -s); pass --platform" >&2; exit 1;;
    esac
fi
# pcm_platform is what metadata.json declares; $platform also names the zip.
case "$platform" in
    macos|linux) pcm_platform="$platform";;
    linux-aarch64) pcm_platform="linux";;
    windows) echo "Windows packages come from build-pcm.ps1" >&2; exit 2;;
    *) echo "--platform must be 'macos', 'linux' or 'linux-aarch64' (got '$platform')" >&2; exit 2;;
esac
if [ ! -f "$binary" ]; then
    echo "Binary not found: $binary" >&2
    echo "Build it first: cargo build --release -p copperpour" >&2
    exit 1
fi

staging="$(mktemp -d)/copperpour-pcm-$version"
mkdir -p "$staging/plugins/bin" "$staging/plugins/resources" "$staging/resources"

# Plugin files
cp "$repo_root/plugin/__init__.py"          "$staging/plugins/"
cp "$repo_root/plugin/plugin.json"          "$staging/plugins/"
cp "$repo_root/plugin/settings_launcher.py" "$staging/plugins/"
cp "$repo_root/plugin/requirements.txt"     "$staging/plugins/"
cp "$repo_root/plugin/native_bridge.py"     "$staging/plugins/"
cp "$binary"                                "$staging/plugins/bin/$bin_name"
chmod +x "$staging/plugins/bin/$bin_name"
# Icons: PCM dialog icon at resources/, toolbar icon inside plugins/
cp "$repo_root/packaging/resources/icon.png" "$staging/resources/icon.png"
cp "$repo_root/packaging/resources/icon.png" "$staging/plugins/resources/icon.png"

# metadata.json: stamp per-OS PCM version + install_size + platforms. download_*
# are OMITTED inside the zip, matching build-pcm.ps1: the schema only requires
# version/status/kicad_version, and placeholder values are lies that PCM shows
# to users ("Download Size: 1 B"). The real values (printed below) go into the
# kicad-addons repository submission.
#
# install_size is every file the zip carries, metadata.json included: KiCad's
# addon repository sums the unzipped files and rejects a package more than
# 1024 bytes off (#398). metadata.json holds its own size, so it is rewritten
# until the number it states stops changing its length.
#
# The heredoc stays out of $( ... ): macOS's bash 3.2 scans a command
# substitution for quotes, heredoc text included, and an apostrophe there
# breaks the parse (#408). The computed values go through a file beside $staging.
info_file="$(dirname "$staging")/metadata_info"
python3 - "$repo_root/packaging/metadata.json" "$staging/metadata.json" "$version" "$staging" "$pcm_platform" > "$info_file" <<'PY'
import json, os, re, sys
src, dst, version, staging, platform = sys.argv[1:6]
offsets = {"linux": 1, "macos": 2, "windows": 3}
match = re.fullmatch(r"(0|[1-9]\d{0,3})\.(0|[1-9]\d{0,3})\.(0|[1-9]\d{0,4})", version)
if not match:
    sys.exit(f"release version {version!r} must be numeric major.minor.patch (up to 4.4.5 digits)")
major, minor, patch = (int(part) for part in match.groups())
pcm_version = f"{major}.{minor}.{patch * 10 + offsets[platform]}"

m = json.load(open(src))
# The repo metadata.json may carry one stamped entry per released platform
# package; the metadata INSIDE a zip must describe only the package being
# built, so keep just the first entry as the template.
v = m["versions"][0]
m["versions"] = [v]
v["version"] = pcm_version
# This package carries one platform's native binary — say so, or PCM offers a
# macOS build to a Windows user and vice versa.
v["platforms"] = [platform]
for field in ("download_sha256", "download_url", "download_size"):
    v.pop(field, None)
others = sum(os.path.getsize(os.path.join(d, f))
             for d, _, fs in os.walk(staging) for f in fs
             if os.path.join(d, f) != dst)
total = others
for _ in range(8):
    v["install_size"] = total
    with open(dst, "w") as out:
        json.dump(m, out, indent=2)
        out.write("\n")
    if others + os.path.getsize(dst) == total:
        break
    total = others + os.path.getsize(dst)
else:
    sys.exit("install_size did not settle")
print(pcm_version)
print(total)
PY
pcm_version="$(sed -n '1p' "$info_file")"
install_size="$(sed -n '2p' "$info_file")"

# Zip it (staged contents at the archive root, matching Compress-Archive)
mkdir -p "$out_dir"
# zip runs from inside $staging below; a relative --out would resolve there
# and fail with "Could not create output file". Absolutize it first.
out_dir="$(cd "$out_dir" && pwd)"
zip_path="$out_dir/copperpour-pcm-v$version-$platform.zip"
rm -f "$zip_path"
( cd "$staging" && zip -rqX "$zip_path" metadata.json plugins resources )

if command -v shasum >/dev/null 2>&1; then
    sha="$(shasum -a 256 "$zip_path" | awk '{print $1}')"
else
    sha="$(sha256sum "$zip_path" | awk '{print $1}')"
fi
size="$(python3 -c 'import os,sys; print(os.path.getsize(sys.argv[1]))' "$zip_path")"

echo ""
echo "PCM package: $zip_path"
echo "  pcm_version:     $pcm_version"
echo "  download_size:   $size"
echo "  install_size:    $install_size"
echo "  download_sha256: $sha"
echo "  platforms:       [$pcm_platform]"
if [ "$platform" = "linux-aarch64" ]; then
    echo "  note:            merge with the linux (x86_64) zip via packaging/merge-pcm.py"
else
    echo "  download_url:    https://github.com/Copperpour/Copperpour/releases/download/v$version/copperpour-pcm-v$version-$platform.zip"
fi
