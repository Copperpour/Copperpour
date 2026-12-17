### `check_freerouting` gives the JAR `-help` probe 30 seconds (patch release)

`check_freerouting` previously timed out its `-help` JAR check after 10 seconds even
though its MCP bridge startup check already allowed 30 seconds. On slow runners or cold
JVMs, Freerouting startup could exceed 10 seconds and report `available: false` and
`version_checked: false` for a working installation.

The `-help` probe now waits up to 30 seconds before timing out (reporting
`"Java command timed out after 30 seconds"` in `version_output`), matching the MCP bridge
startup budget. The `java -version` check keeps its 10-second timeout. Callers need no
changes.
