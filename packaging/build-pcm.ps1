# Assemble the KiCAD PCM plugin package for Copperpour.
#
# Produces a zip laid out the way KiCAD's Plugin and Content Manager expects
# for "Install from File" and for kicad-addons repository submission:
#
#   metadata.json            PCM package manifest (per-OS PCM version stamped in)
#   plugins/                 installed into KiCAD's scripting/plugins dir
#     __init__.py            KiCad 10 native bridge bootstrap
#     plugin.json            KiCAD 10 IPC plugin manifest
#     settings_launcher.py   IPC launcher for Copperpour Settings
#     requirements.txt       dependency manifest for KiCad's Python loader
#     native_bridge.py       authenticated KiCad 10 native Specctra bridge
#     resources/icon.png     toolbar icon (referenced by plugin.json)
#     bin/copperpour.exe     the MCP server binary
#   resources/
#     icon.png               icon shown in the PCM dialog
#
# Each OS publishes its own PCM zip with a unique encoded PCM version
# (patch * 10 + os: 1=linux, 2=macos, 3=windows; #1712) while keeping the
# release tag vX.Y.Z in zip filenames and download URLs.
#
# Usage:
#   ./packaging/build-pcm.ps1 -Version 0.22.0 -BinaryPath target/release/copperpour.exe `
#       [-Platform windows] [-OutDir dist]
#
# Prints the zip path, encoded PCM version, size, and SHA256.

param(
    [Parameter(Mandatory = $true)][string]$Version,
    [Parameter(Mandatory = $true)][string]$BinaryPath,
    # Retained only to reject old calls without shifting positional arguments.
    [string]$ViewerPath = "",
    [ValidateSet("windows")][string]$Platform = "windows",
    [string]$OutDir = "dist"
)

$ErrorActionPreference = "Stop"
$repoRoot = Split-Path -Parent $PSScriptRoot

if ($PSBoundParameters.ContainsKey("ViewerPath")) {
    throw "-ViewerPath was retired: the browser viewer is embedded in copperpour; remove this argument"
}

if ($Version -notmatch '^(0|[1-9]\d{0,3})\.(0|[1-9]\d{0,3})\.(0|[1-9]\d{0,4})$') {
    throw "Release version '$Version' must be numeric major.minor.patch (up to 4.4.5 digits)"
}
$versionParts = $Version.Split('.')
$pcmPatch = ([int]$versionParts[2]) * 10 + 3
$pcmVersion = "$($versionParts[0]).$($versionParts[1]).$pcmPatch"

if (-not (Test-Path $BinaryPath)) { throw "Binary not found: $BinaryPath" }

$staging = Join-Path ([System.IO.Path]::GetTempPath()) "copperpour-pcm-$Version"
if (Test-Path $staging) { Remove-Item $staging -Recurse -Force }
New-Item -ItemType Directory -Path "$staging/plugins/bin", "$staging/plugins/resources", "$staging/resources" -Force | Out-Null

# Plugin files
Copy-Item "$repoRoot/plugin/__init__.py" "$staging/plugins/"
Copy-Item "$repoRoot/plugin/plugin.json" "$staging/plugins/"
Copy-Item "$repoRoot/plugin/settings_launcher.py" "$staging/plugins/"
Copy-Item "$repoRoot/plugin/requirements.txt" "$staging/plugins/"
Copy-Item "$repoRoot/plugin/native_bridge.py" "$staging/plugins/"
Copy-Item $BinaryPath "$staging/plugins/bin/copperpour.exe"

# Icons: PCM dialog icon at resources/, toolbar icon inside plugins/
Copy-Item "$repoRoot/packaging/resources/icon.png" "$staging/resources/icon.png"
Copy-Item "$repoRoot/packaging/resources/icon.png" "$staging/plugins/resources/icon.png"

# Metadata with the per-OS PCM version stamped in. The schema only *requires*
# version/status/kicad_version; download_* fields are OMITTED inside the zip —
# an empty string violates the sha256 pattern and placeholder values are lies.
# The real values (printed below) go into the kicad-addons repo submission.
$metadata = Get-Content "$repoRoot/packaging/metadata.json" -Raw | ConvertFrom-Json
# The repo metadata.json may carry one stamped entry per released platform
# package; the metadata INSIDE a zip must describe only the package being
# built, so keep just the first entry as the template.
$metadata.versions = @($metadata.versions[0])
$metadata.versions[0].version = $pcmVersion
# This package carries one platform's native binary — say so, or PCM offers a
# Windows build to a macOS user and vice versa. [string[]] keeps ConvertTo-Json
# from collapsing the single-element array into a bare string.
$metadata.versions[0] | Add-Member -NotePropertyName platforms -NotePropertyValue ([string[]]@($Platform)) -Force
foreach ($field in @("download_sha256", "download_url", "download_size")) {
    $metadata.versions[0].PSObject.Properties.Remove($field)
}
# install_size is every file the zip carries, metadata.json included: KiCad's
# addon repository sums the unzipped files and rejects a package more than
# 1024 bytes off (#398). metadata.json holds its own size, so it is rewritten
# until the number it states stops changing its length.
$otherSize = [long](Get-ChildItem $staging -Recurse -File | Measure-Object Length -Sum).Sum
$installSize = $otherSize
$settled = $false
for ($i = 0; $i -lt 8 -and -not $settled; $i++) {
    $metadata.versions[0] | Add-Member -NotePropertyName install_size -NotePropertyValue ([long]$installSize) -Force
    $metadata | ConvertTo-Json -Depth 10 | Set-Content "$staging/metadata.json"
    $total = $otherSize + (Get-Item "$staging/metadata.json").Length
    if ($total -eq $installSize) { $settled = $true } else { $installSize = $total }
}
if (-not $settled) { throw "install_size did not settle" }

# Zip it
New-Item -ItemType Directory -Path $OutDir -Force | Out-Null
$zipPath = Join-Path (Resolve-Path $OutDir) "copperpour-pcm-v$Version-$Platform.zip"
if (Test-Path $zipPath) { Remove-Item $zipPath -Force }
Compress-Archive -Path "$staging/*" -DestinationPath $zipPath

$sha = (Get-FileHash $zipPath -Algorithm SHA256).Hash.ToLower()
$size = (Get-Item $zipPath).Length

Write-Host ""
Write-Host "PCM package: $zipPath"
Write-Host "  pcm_version:     $pcmVersion"
Write-Host "  download_size:   $size"
Write-Host "  install_size:    $installSize"
Write-Host "  download_sha256: $sha"
Write-Host "  platforms:       [$Platform]"
Write-Host "  download_url:    https://github.com/Copperpour/Copperpour/releases/download/v$Version/copperpour-pcm-v$Version-$Platform.zip"
