### `copperpour mcp-config` and Manual setup in Settings (minor release)

`copperpour mcp-config [--client <client>]` prints the settings entry that connects a
client to this copy of Copperpour. Supported `--client` values are `codex`, `claude`,
`claude_desktop`, `cursor`, and `antigravity` (alias `agy`).

With `--client`, stdout holds only the entry and stderr names the settings file. Without
`--client`, stdout holds a labeled entry and file path for every supported client. An
unknown client or any other argument exits with code 1 and prints an error on stderr.
The command changes no files and does not read the client's own settings file.

In Copperpour Settings, each client's dialog includes **Manual setup** with the settings
file path, the same entry, and a copy button, backed by a new `manual` object on each
client in the `client-setup` response. Claude Desktop omits **Manual setup** when Settings
reports the Copperpour extension, because an entry beside it would start a second copy.

Existing commands and existing `client-setup` response fields are unchanged. No action is
needed from callers.
