### `copperpour --version` identifies development builds (patch release)

For a development build, `copperpour --version` and `copperpour -V` append the
short Git commit as SemVer build metadata, for example `copperpour 0.18.0+fce0e5be`.
Release builds and builds without Git metadata still print the package version.
Scripts comparing package versions can strip the `+<commit>` suffix.

`get_installation_info` reports the full label in
`installation.binary_on_disk.version`. A successful `reload_server` response reports
the full on-disk label in `candidate_version` and the serving process's plain package
version in `running_version`. Both tools compare package versions for ordering.

When a server started from an earlier build probes a development binary with this
suffix on disk, `get_installation_info` reports `newer_than_running: null` and
`reload_server` refuses the version comparison, even with `allow_same_version=true`.
Restart the MCP client once to launch the new binary. After that, reloading a build
with the same package version still requires `allow_same_version=true`.
