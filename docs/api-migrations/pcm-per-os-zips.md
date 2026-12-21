### Per-OS KiCad PCM zips replace the merged 3-OS archive (minor release)

The monolithic 3-OS KiCad PCM release archive (`copperpour-pcm-v<version>.zip`)
and the separate `copperpour-pcm-v<version>-linux-aarch64.zip` release asset
have been retired. Releases now publish one PCM zip per OS
(`copperpour-pcm-v<version>-linux.zip`, `copperpour-pcm-v<version>-macos.zip`,
and `copperpour-pcm-v<version>-windows.zip`), keeping each archive well under
KiCad's 100 MB addon repository download limit.

The published `copperpour-pcm-v<version>-linux.zip` bundles both `x86_64` and
`aarch64` Linux binaries (`plugins/bin-linux-x86_64/copperpour` and
`plugins/bin-linux-aarch64/copperpour`) behind `plugins/bin/copperpour`
(`packaging/pcm-launcher.sh`) and `plugins/settings_launcher.py`. The macOS zip
carries the universal binary at `plugins/bin/copperpour`, and the Windows zip
carries `plugins/bin/copperpour.exe`. Existing installations from the 3-OS
archive (`plugins/bin-macos/copperpour`) remain supported by
`settings_launcher.py`, `pcm-launcher.sh`, and `copperpour init`/`uninstall`.

To satisfy KiCad PCM's unique numeric version rule across per-OS entries, each
OS zip and submission entry stamps `patch * 10 + os` (`1` = Linux, `2` = macOS,
`3` = Windows; for example, `0.22.0` becomes `0.22.1`, `0.22.2`, and `0.22.3`),
while `copperpour --version`, Git tags, release filenames, and `.mcpb` bundles
retain `X.Y.Z`. `packaging/merge-pcm.py` now merges the two Linux architecture
zips into `copperpour-pcm-v<version>-linux.zip`, and
`packaging/pcm-submission-metadata.py` accepts the three per-OS zips and emits
three `versions` entries.

#### What callers and users should do

- Download the per-OS zip for your platform
  (`copperpour-pcm-v<version>-{linux,macos,windows}.zip`). Linux ARM64 users
  install `copperpour-pcm-v<version>-linux.zip` directly instead of a separate
  `linux-aarch64` zip.
- Existing KiCad PCM users on `0.21.0` upgrade cleanly to `0.22.x` without
  manual intervention.
- Release or packaging scripts invoking `packaging/merge-pcm.py` must pass the
  Linux `x86_64` and `aarch64` zips, and scripts invoking
  `packaging/pcm-submission-metadata.py` must pass the dual-arch Linux zip
  together with the macOS and Windows zips.
