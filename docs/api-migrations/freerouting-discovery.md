### Freerouting discovery compares JARs across installations (patch release)

Without `jar_path`, `check_freerouting` and `route_specctra_dsn` now search
all `KICAD<N>_3RD_PARTY` directories and KiCad `major.minor` plugin folders,
including nightlies such as `10.99`. On macOS they also search
`/Applications/freerouting.app/Contents/app`.

Discovery compares file-name versions across all locations. For the macOS
app's `freerouting-executable.jar`, it reads the version from `freerouting.cfg`
when available. The highest version wins, starting with 2.3.0, which
introduced the stdio MCP server. If none qualifies,
an unversioned JAR takes priority over an older release. Discovery does not
probe each candidate. Use `check_freerouting` to check the selected JAR or
pass `jar_path` to pin one.
