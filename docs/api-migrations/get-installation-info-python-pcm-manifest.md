### `get_installation_info` recognises KiCad PCM `python` manifests (patch release)

`get_installation_info` previously classified a KiCad Plugin and Content Manager (PCM)
install as `"kicad_pcm"` only when the sibling `plugin.json` declared
`"runtime": {"type": "exec"}`. Because Copperpour's shipped KiCad 10 `plugin.json`
declares `"runtime": {"type": "python"}` for `settings_launcher.py`, PCM installations
were reported as `"unknown"`.

`get_installation_info` now accepts both `"python"` and `"exec"` for `runtime.type`
when verifying the sibling `plugin.json` manifest. Callers checking
`installation.source` now receive `"kicad_pcm"` on current PCM installs; no input
changes are required.
