### Remove Konnect migration and compatibility fallbacks (minor release)

Copperpour no longer carries the temporary migration and compatibility shims from
the Konnect rename:

- **Environment variables:** `KONNECT_STATE_DIR`, `KONNECT_BRIDGE_DIR`,
  `KONNECT_BUILD_COMMIT`, and other `KONNECT_*` fallbacks are no longer read. Use
  the `COPPERPOUR_*` names instead.
- **Directories, design hashes, and document locks:** `~/.konnect`,
  `~/Library/Application Support/konnect`, `%APPDATA%\konnect`,
  `~/.config/konnect`, and `<project>/.konnect` are no longer renamed to their
  `copperpour` / `.copperpour` equivalents on first use, and `.konnect` is no
  longer excluded from the project design-state hash. Rename or remove any
  remaining `.konnect` directory before upgrading so legacy copies of KiCad files
  do not shift the design hash or invalidate persisted gate/baseline results.
  Cooperative document locks now default to `<local-data-dir>/copperpour/locks`
  and use a new lock-name hash domain (`copperpour-document-lock-v1`), even when
  `COPPERPOUR_STATE_DIR` is set explicitly. Stop all older Copperpour instances
  (standalone and embedded) and upgrade all MCP clients before resuming writes so
  mixed-version writers do not edit the same document concurrently without sharing
  a lock.
- **Config file discovery:** `konnect.toml` in the working directory is no longer
  discovered automatically. Rename it to `copperpour.toml` or pass `--config`.
- **Transaction journals:** `copperpour transaction status | recover | abandon`
  and pre-write recovery no longer read `.konnect-transaction-*.json` journals.
  Recover or abandon any pending `.konnect-transaction-*` journal with an earlier
  release before upgrading.
- **CLI guidance, hooks, and agents:** `copperpour skill konnect` is no longer an
  alias for `copperpour`, `copperpour init` / `uninstall` no longer remove a
  legacy `konnect/` skill directory or replace/remove hooks naming a `konnect`
  executable, Claude `PreToolUse` hook matchers match only
  `mcp__(copperpour|Copperpour)__(...)`, and bundled Claude agents allowlist only
  `mcp__copperpour__*` and `mcp__Copperpour__*`. If you previously installed
  hooks through the `konnect` alias, remove any remaining `konnect` hook entries
  from `~/.claude/settings.json` (or run `copperpour init` / `uninstall` on an
  earlier release before upgrading), rename the MCP server entry to `copperpour`,
  and re-run `copperpour init`.
- **Binary version probes (`get_installation_info`, `reload_server`):** version
  probes now accept only `copperpour <version>`, not `konnect <version>`.
- **Migration guide:** `docs/MIGRATING_FROM_KONNECT.md` has been removed.
