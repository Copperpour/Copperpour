# Manual configuration

Standard KiCad installations need no executable path configuration. Copperpour
looks for `kicad-cli` on `PATH`, then in known install locations: the Windows
registry and common install directories, the macOS app bundle, or Linux system
binary directories. The KiCad project manager is also discovered automatically.
The API socket is discovered when KiCad is running with its API enabled.

Use overrides for an unusual installation, to select a particular KiCad version,
or when automatic discovery cannot identify your API socket.

## Check discovery first

Ask your AI client to call `get_installation_info`. Its
`prerequisite_health` block reports the observed CLI path, version, and IPC
readiness. Its `configuration` block identifies the configuration file used
by the running server and any files it shadowed. After changing that file,
restart the server to load it.

## Set executable paths

Edit the active server configuration, or pass `--config /absolute/path/to/copperpour.toml`
as server arguments in your MCP client. An explicit `--config` bypasses the
normal configuration search. Restart the server after editing its settings.

For example, to select a macOS installation explicitly:

```toml
kicad_cli = "/Applications/KiCad/KiCad.app/Contents/MacOS/kicad-cli"
kicad_binary = "/Applications/KiCad/KiCad.app/Contents/MacOS/kicad"
```

These are the standard app-bundle paths and normally do not need to be set.
Replace them with the actual paths for a custom installation. Set only the
fields you need to override. `kicad_cli` is used for exports and checks;
`kicad_binary` selects the KiCad project manager used to launch the UI.

The version `kicad_cli` reports also picks KiCad's settings folder, such as
`%APPDATA%\kicad\10.0` for 10.0.8. Copperpour reads and writes the global library
tables there, and reads KiCad's path variables. It uses the newest version folder
only when `kicad_cli` reports no version — also when `kicad_cli` is blank,
which disables the CLI entirely.

KiCad's stock symbols, footprints and 3D models come from the installation that
holds `kicad_cli` first, then from the other installations Copperpour finds. A
library variable exported to the server, such as `KICAD10_SYMBOL_DIR`, still comes
before both.

The per-user TOML configuration locations are:

| OS | Path |
| --- | --- |
| Windows | `%APPDATA%\copperpour\config.toml` |
| macOS | `~/Library/Application Support/copperpour/config.toml` |
| Linux | `~/.config/copperpour/config.toml` |

Only the first existing configuration file is loaded; settings from later files
are not merged. A working-directory configuration or plugin `settings.json` can
therefore shadow the per-user file. See the
[configuration search order](KICAD_INTEGRATION.md#configuration) before creating
another file. JSON configuration uses the same field names.

## Override the API socket

Leave `ipc_address` unset for automatic discovery. If discovery is ambiguous,
copy the endpoint KiCad shows under **Preferences → Plugins** into the active
configuration, for example:

```toml
ipc_address = "ipc:///tmp/kicad/api.sock"
```

That address is an example, not a portable default. A configured address takes
precedence over `KICAD_API_SOCKET` and discovery. See
[IPC socket troubleshooting](TROUBLESHOOTING.md#kicad-ipc-socket-path-not-configured)
for discovery and reconnection behavior.

For other server settings, see the
[configuration reference](KICAD_INTEGRATION.md#configuration). Whether your
MCP client needs `eager_toolsets` is in
[Which clients see a loaded toolset](TROUBLESHOOTING.md#which-clients-see-a-loaded-toolset).

## Startup tool list

On MCP `2026-07-28`, `tools/list` is fixed when the server starts, with no
`load_toolset`. With nothing configured, Copperpour sends the full catalogue
(about 506 KB, roughly 127,000 tokens for a client that loads every tool
definition up front; clients that defer tool definitions do not pay that cost),
and each tool keeps its own approval prompt in the client.

Set `startup_tools` to serve a shorter list to `2026-07-28` clients. For the
starter kit (`project`, `config`) plus the meta-tools only:

```toml
startup_tools = []
```

For the starter kit plus named tools or whole toolsets:

```toml
startup_tools = ["sch_components", "sch_wiring", "route_trace"]
```

In `settings.json`, use the same key (`"startup_tools": ["sch_components"]`). A
name that is neither a tool nor a toolset of the build stops the server at
startup with an error naming it. `startup_tools` affects `2026-07-28` clients
only, and `eager_toolsets` affects `2025-06-18` clients only. Restart the server
after changing either setting. See [MCP `2026-07-28`](TOOL_SYSTEM.md#mcp-2026-07-28)
for how unlisted tools are reached when `startup_tools` is set.

## Database library SQLite files

Set `dblib_sources` to point a KiCad database library (`.kicad_dbl`) directly at its
SQLite file, for example on headless or CI machines, under Flatpak, or when Copperpour
cannot find or refuses the library's ODBC data source. Keys are exact, case-sensitive
nicknames from KiCad's symbol library table. Each value is an absolute file path, or an
ODBC connection string with a SQLite `Driver` and `Database=<file>` (values with a
`Driver` or `Database` option count as connection strings; all others count as paths).

```toml
[dblib_sources]
"KC-dblib" = "/srv/parts/KC.sqlite"
```

```json
{ "dblib_sources": { "KC-dblib": "C:/parts/KC.sqlite" } }
```

Paths must be absolute; `${CWD}` (the `.kicad_dbl` folder), `${KIPRJMOD}`, and KiCad path
variables work. On Windows, write TOML paths in single quotes (`'C:\parts\KC.sqlite'`) or
with forward slashes; in JSON, double the backslashes or use forward slashes.

With `dblib_sources`, you choose which file Copperpour reads. Copperpour does not compare
it with the database KiCad opens: if it names a different file, symbols are read and
placed from that file and may differ from what KiCad shows. KiCad never reads this
setting. It overrides where the database is without falling back to `.kicad_dbl`'s
`source`, while `.kicad_dbl` is still read for tables, keys, fields, and number format.

Databases open read-only and only SQLite is supported. Values never appear in tool
answers, errors, logs, or `get_installation_info`; SQLite needs no login, so leave user
names and passwords out. Copperpour reads `dblib_sources` at startup, so restart after
editing; the Settings page has no field for it and keeps what the file holds.

## Override the home directory

Set `COPPERPOUR_HOME` to an absolute directory to make Copperpour use it as the
home directory in place of the account's. Everything Copperpour finds under
the home directory then comes from there:

- the client profiles `copperpour init`, `status` and `uninstall` manage, such
  as `~/.claude` and `~/.agents/skills`, and their install records under
  `~/.copperpour`;
- on Linux, the per-user configuration (`~/.config/copperpour/config.toml`) and
  state directory (`~/.copperpour`); on macOS, the per-user data directory
  (`~/.copperpour`);
- on macOS and Linux, the KiCad files Copperpour looks for under the home
  directory, such as `~/.config/kicad` and, on macOS, `~/Applications/KiCad`.

On Windows it is the only way to redirect the home directory: Copperpour reads
the account's profile folder there and ignores `HOME`. The tests that give a
server or a test process a temporary home set it beside `HOME`, so on Windows
too they don't read or update the developer's own `~/.claude`; the tests of a
relative `HOME` remove it. Servers started through `McpProcess::spawn_in_dir`
get no temporary home and use the inherited one. A relative value is rejected
rather than replaced by the account's home: per-user paths then report the home
directory as unknown. An empty value counts as unset. Issue reports scrub the
account's own home as well as the override.

## Issue reporting and privacy

Copperpour can send structured bug reports and feature requests to the `copperpour` Sentry project (via the `report_issue` meta-tool) so agents can report bugs or missing capabilities without a GitHub account. Automatic sending is **off by default**: panics, `handler_error`, and `mutation_outcome_uncertain` results are scrubbed and stored locally (`0600` on Unix) in the Copperpour state directory, and the agent asks you before anything is sent.

### What is sent

- Issue category, bug vs. feature-request tag, and the agent's summary/details (which you approve before sending).
- Server context: Copperpour version (`copperpour@<version>`) and build features, OS/arch, KiCad and `kicad-cli` versions, and MCP transport.
- Recent sanitized call records: tool name, toolset, status, `error_kind`, and duration.
- For a captured panic or error: the tool, `error_kind`, the panic location in Copperpour's source, and a fingerprint of the message. The message itself is never stored or sent, because it can name references, nets or files.

### What is never sent

- Design files, file contents, net/reference/value/label names, or tool arguments/results.
- Absolute filesystem paths (home directories become `~`, project roots become `<project>`, and non-Copperpour path components are dropped).
- Usernames, hostnames, or IP addresses (`send_default_pii = false`, `server_name` unset).

### Configuration and opt-out

Configure `[issue_reporting]` in your active `config.toml` (or via **Tools → External Plugins → Copperpour** in KiCad):

```toml
[issue_reporting]
enabled = true      # master switch (default: true)
capture = true      # store scrubbed crash/error reports locally and ask (default: true)
automatic = false   # send captured crash/error reports without asking (default: false)
```

Environment overrides:

- `COPPERPOUR_ISSUE_REPORTING=0` disables issue reporting completely (no local capture, `report_issue` refuses and sends nothing).
- `DO_NOT_TRACK=1` forces `automatic = false`.
- Offline builds (`cargo build --no-default-features`) omit the `issue-reporting` feature, Sentry, and all outbound HTTP client code.

## Update check

Copperpour looks for a newer release only when you ask: select **Check for updates**
in Copperpour Settings, or run `copperpour status --check-update`. Starting the MCP
server, calling tools and opening Settings never check.

The check sends one request to GitHub's public API for the latest release of
`Copperpour/Copperpour`. The request names the program, `Copperpour`, but not your
version, system or any identifier. GitHub sees your IP address, as with any request.
Drafts and prereleases are ignored. The answer is compared on your machine, and
nothing is downloaded, installed or stored.

When a newer release exists, the result links its release notes and says how to upgrade
the installation you ran it from: KiCad's Plugin and Content Manager, the Claude
Desktop `.mcpb` extension, Homebrew, WinGet, or a release archive.

On Windows, WinGet cannot update Copperpour while any copy of it is running, such as one
started by an AI client or Copperpour Settings. It stops with "Access is denied", and a
failed attempt can remove the `copperpour` command until the next successful run. Close
any running copies of Copperpour and run the same command again.

The request takes at most 10 seconds and uses the system or `HTTPS_PROXY` proxy. If
the check fails, `copperpour status --check-update` still prints the status, then exits
with code 1. Offline builds (`cargo build --no-default-features`) contain no check and
say so.
