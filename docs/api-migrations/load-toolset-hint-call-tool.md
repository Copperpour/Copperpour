### `load_toolset` hint names `call_tool` and the process to restart (minor release)

`load_toolset` replies that add tools still carry `hint`, but its text now
names the same-session `find_tools` + `call_tool` route (read-only tools
only by default) and says to restart the process that owns the MCP
connection instead of the client session. It also points at "Which clients
see a loaded toolset" in `docs/TROUBLESHOOTING.md`. The `hint` key, the
arguments and the loading behavior are unchanged; update any check that
matches the exact hint text.
