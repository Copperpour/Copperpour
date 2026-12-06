### KiCad config and install discovery includes 10.99 nightlies (patch release)

Library, library-table and path tools read KiCad's user config from the highest
`MAJOR.MINOR` folder present (10.99 beats 10.0, 11.0 beats 10.99), not the first of
10.0, 9.0 and 8.0, and honour an absolute `KICAD_CONFIG_HOME`. A machine with both a
stable and a nightly config folder now uses the nightly's.

On Windows, install discovery finds version folders and registry entries beyond 10.0,
9.0 and 8.0, and orders them newest first. With stable 10.0 and a 10.99 nightly
installed side by side, the nightly's `kicad-cli`, GUI and bundled libraries are now
picked unless `kicad_cli` is configured.

The config folder does not follow a configured `kicad_cli`. Someone working in 10.0
with a leftover `10.99` config folder gets global `register_*_library` writes in the
10.99 table, which 10.0 doesn't read. Removing or renaming the stale folder avoids
this.
