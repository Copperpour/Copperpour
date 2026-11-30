### KiCad PCM settings move to the browser (minor release)

Open **Copperpour Settings** in PCB Editor or run `copperpour settings` to open the
same temporary loopback page. The IPC settings action replaces the SWIG dialog and
the hidden `start-server` action. MCP clients keep their existing launch commands
and transport.

The PCM plugin uses `settings_launcher.py` (KiCad's Python IPC runtime) to launch
the bundled native binary for the host OS, keeping a single merged
`copperpour-pcm-v<version>.zip` across Linux, macOS, and Windows. The archive
includes the dependency manifest required by KiCad's Python plugin loader.
On Debian with the default system Python, install `python3-venv` so KiCad
can create the plugin environment. Saves update only edited fields in the
existing plugin `settings.json` and preserve the
remaining settings, including unknown keys and the legacy `ipc_socket_path` name.
To select a different JSON file, run
`copperpour settings --config /path/to/settings.json`.

Quit KiCad and reopen PCB Editor after saving a change to the optional KiCad 10
native Specctra bridge. Restart the Copperpour MCP server to apply server settings
from the JSON file it selects at startup. PCM upgrades retain the existing
`settings.json` through `keep_on_update`.

#### Verified creation failures

When publishing a new file succeeds but syncing its parent directory fails,
the settings page asks you to reload before retrying. The same case now returns
`mutation_outcome_uncertain` through `create_footprint`, `create_symbol`,
`rename_footprint`, `set_custom_rule`, and `set_layer_constraints`.
`create_3d_model` reports the same error kind with the shared readback
diagnostic. Inspect the destination before retrying.
