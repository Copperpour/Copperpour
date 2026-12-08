### `route_specctra_dsn` reports a blocked Java prerequisite by kind (minor release)

`route_specctra_dsn` returns `error.kind: plan_blocked` with
`error.operation: route_specctra_dsn` when the selected Java executable cannot be
found at launch or its reported release is older than the Freerouting JAR's entry
class requires. Read `error.reasons` for the executable and, for an older runtime,
the installed and required releases. These refusals leave the SES, diagnostics
log, and output directory untouched.

Install a compatible JDK or set `JAVA_HOME` in the Copperpour server's environment,
then restart the server if you changed its environment. Use `check_freerouting`
with the same JAR to verify `available` and `bridge_available`, then retry the
routing call with the same output path.

`check_freerouting` and the routing probe read the Java release from the JVM's
version banner. A launcher preamble such as `JAVA_TOOL_OPTIONS` can no longer be
mistaken for the version. The routing probe has a ten-second limit before the job
timer starts. An inconclusive version check still allows the normal Freerouting
launch. Other startup and routing failures retain their diagnostics and remain
reportable.
