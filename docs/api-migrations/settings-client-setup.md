### Settings can register MCP clients and update native guidance (minor release)

Copperpour Settings reports user-level Codex, Claude Code, and Antigravity MCP
registration. Select **Install Copperpour MCP** to add the current executable
to a detected profile, then restart the client. The generated command uses the
new `--stdio` server flag to select standard input/output for that launch,
including when the base configuration selects HTTP or both transports.
Settings recognizes existing stdio or dual-transport entries with an absolute
server config path, including a symlink to a readable regular file. It checks
the configuration without opening the client or binding its HTTP address.
Client profile files still need to be regular files for automatic edits.
Setup actions are disabled while the Settings session is closing.
Close the client or finish saving settings before registering. A client can
save between Copperpour's final profile revision check and replacement.
Before restarting after a downgrade to a binary without `--stdio`, disable
the generated entry or restore a manual entry that serves stdio. Keep the
flag for any entry that still points to a supporting binary.
For conflicting entries or unsupported profiles, inspect the client configuration
and follow the
[manual setup instructions](../../README.md#step-2-register-the-mcp-server).

Antigravity detection checks for its CLI on PATH or an existing
`~/.gemini/config` directory. Registration writes `mcp_config.json` with
a stdio command and preserves unrelated entries. A disabled Copperpour entry
or one using `serverUrl` is a conflict. Review the entry in Antigravity before
retrying.

**Update guidance** uses the install manifest (for Claude Code and Codex) or
the `.copperpour-skills.json` ownership marker (for Antigravity under
`~/.gemini/config/skills`) to preserve local edits.
Guidance refreshes, including those checked by `get_installation_info`, use
revision-checked replacements for unmodified files and Claude hooks. If a target
changes during the update, that item can remain out of sync. Antigravity checks
a retired skill's contents before deleting it. An external edit can land between
that check and deletion. Wait for edits to finish before starting a guidance
update.

The Settings updates share a per-home lock with `copperpour init` and
`copperpour uninstall` for the same guidance target. Retry after the other
operation finishes if the lock is busy. Antigravity reports confirmed file
changes if an update stops partway through and reports uncertain verification
after a failed readback. Inspect the files and status before retrying.

Copperpour stages newly bundled files on the same filesystem and keeps
publication evidence until it verifies the updated ownership record. On Unix,
it syncs the record's directory before removing the evidence. A retry checks
file identity and digest before recovering ownership for files still in the
bundle. Identical files supplied outside Copperpour stay untracked. If an
existing file was replaced just before its ownership record failed to save,
retry with the same bundle to repair its record. A subsequent bundle can
leave that file for manual review. If a staged file's target is missing, a
Settings retry leaves it missing for manual review. Use an explicit install to
restore it. When the guidance filesystem cannot create hard links, explicitly
install new guidance with `copperpour init --client codex`, `--client claude`, or
`--client antigravity`. Save local edits first. Codex and Claude Code init can
replace differing files. Antigravity init refuses edited or unowned files.

For Claude Code and Codex, the next server session retries failed updates
and repairs stale ownership for files that match the bundle. If an update
stopped after saving the current manifest, startup or **Update guidance**
finishes advancing the install marker once the guidance is current.
