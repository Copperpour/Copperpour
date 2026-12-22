### Homebrew installs register the stable `bin/copperpour` path (patch release)

On Linux, `current_exe()` resolves the Homebrew `bin/copperpour` symlink to the
versioned keg path (`<prefix>/Cellar/copperpour/<version>/bin/copperpour`). The
Settings page "Install Copperpour MCP" button and `copperpour init` registered
that versioned path, so `brew upgrade` (which removes the old keg) left
registrations and hooks pointing at a missing file.

`registered_executable()` now maps a Homebrew Cellar path back to the stable
`<prefix>/bin/copperpour` symlink. New registrations and hooks name the stable
path, which Homebrew keeps updated across upgrades. A keg that `bin/copperpour`
does not point to, because it is unlinked or another version is linked, keeps its
Cellar path. `copperpour uninstall` removes hooks written with either path.

If you registered Copperpour MCP before this fix, your MCP client configuration
still names the old versioned keg path. Replace the `command` in your MCP client
config (for example `.mcp.json` or `~/.claude.json`) with
`<prefix>/bin/copperpour` (for example `~/.linuxbrew/bin/copperpour` on Linux or
`/opt/homebrew/bin/copperpour` on macOS ARM). Then rerun `copperpour init` to
refresh the hooks; `init` updates hooks only, not the MCP client registration.
