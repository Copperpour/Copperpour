### Settings can register Cursor and Claude Desktop (minor release)

**AI clients** in Copperpour Settings also covers Cursor (`~/.cursor/mcp.json`) and
Claude Desktop (`claude_desktop_config.json`). On Windows it uses the packaged app's
private folder under `%LOCALAPPDATA%\Packages` when there is one. Status checks write
nothing, and connecting keeps the file's other settings and servers.

If the Copperpour `.mcpb` extension is installed in Claude Desktop, Settings reports it
and refuses to add a second registration. An enabled extension beside a settings file
entry is a conflict: keep one of them.

A conflict caused by an entry for another executable shows that entry's command and
this copy's path, for every client. Replace or remove the existing entry.

**Update skills** also refreshes Cursor's skills. `copperpour init` and
`copperpour uninstall` for `~/.cursor/skills` now take the same lock as Settings, so
one started while another runs is refused: retry it when the other finishes.

Gemini CLI is not offered: for individual and free users, Google replaced it with
Antigravity CLI, which Settings already covers. Enterprise customers who keep Gemini
CLI can register Copperpour by hand, and `copperpour init --client gemini` still works.
