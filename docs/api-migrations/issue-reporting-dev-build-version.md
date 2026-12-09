### `report_issue` and pending reports include dev-build commit in `version` (patch release)

Development builds compiled from a Git checkout now record `<version>+<8-char-sha>`
(matching `copperpour --version` and install markers) instead of bare `<version>` in
`payload.version` on locally captured pending reports and in the Sentry `release` field
(`copperpour@<version>+<8-char-sha>`) sent by `report_issue` and automatic capture. When
a pending report is deduplicated by signature on a newer build, `payload.version` is
updated to the latest build's version.

Release builds (where `COPPERPOUR_BUILD_COMMIT` is supplied by the build environment) and
builds without Git metadata keep the bare `<version>` and `copperpour@<version>`. No
schema or caller changes are required.
