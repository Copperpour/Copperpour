### Global library tools use the running KiCad's settings folder (patch release)

Tools that read or write KiCad's global library tables, path variables or library
overrides use the settings folder of the version `kicad_cli` reports: `10.0` for
10.0.8. They took the newest `MAJOR.MINOR` folder before, so a `10.99` folder left
by a removed nightly hid the stable KiCad's global libraries, and placing a
`Device` symbol was refused with `plan_blocked`. The newest folder is still used
when `kicad_cli` reports no version, including a blank `kicad_cli`, which
disables the CLI.

If the matching folder does not exist, the global tables are empty until KiCad or
a global `register_*_library` call creates it. Other versions' folders are not read.

With both a stable KiCad and a nightly installed, set `kicad_cli` to the one you
work in. Libraries that an earlier release registered in the newer folder are not
moved: register them again.
