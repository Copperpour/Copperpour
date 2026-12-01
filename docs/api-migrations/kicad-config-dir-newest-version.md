### KiCad config and install discovery includes 10.99 nightlies (patch release)

Library, library-table and path tools read KiCad's user config from the highest
`MAJOR.MINOR` folder present (10.99 beats 10.0, 11.0 beats 10.99), not the first of
10.0, 9.0 and 8.0, and honour an absolute `KICAD_CONFIG_HOME`. On Windows, install
discovery also finds version folders and registry keys beyond 10.0, 9.0 and 8.0.
A machine with both a stable and a nightly config folder now uses the nightly's.
