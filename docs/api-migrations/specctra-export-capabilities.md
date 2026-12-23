### `export_specctra_dsn` reports the SES import and Freerouting routing as available (patch release)

Issue #1813. `capabilities.ses_import_available` and
`capabilities.freerouting_bridge_available` in the `export_specctra_dsn` response were
always `false`, also in builds that serve the tools for both. They now follow the build:

- `ses_import_available` is `true`: every build serves `plan_specctra_ses_import` and
  `apply_specctra_ses`.
- `freerouting_bridge_available` is `true` when the build serves `route_specctra_dsn`, as
  release builds do, and `false` in one without the `freerouting` feature.

Neither says that a Freerouting JAR or Java is installed: `check_freerouting` does.
Callers that stopped after the export because of these values can go on to
`route_specctra_dsn` or `plan_specctra_ses_import`.
