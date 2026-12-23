### `copperpour status --check-update` and an update check in Settings (minor release)

`copperpour status` accepts `--check-update`. After the usual status it asks GitHub for
the latest Copperpour release and prints whether this build is current, with the release
notes link and upgrade steps for this installation. It exits with code 1 if the check
fails. Copperpour Settings has the same check behind **Check for updates**.

Without the flag or the button, Copperpour never makes this request, and no tool or
server behavior changes. Callers don't need to do anything. Builds with
`--no-default-features` report that they have no update check; the new Cargo feature is
`update-check`.
