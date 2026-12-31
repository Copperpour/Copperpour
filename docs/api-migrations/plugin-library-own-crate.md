### The `copperpour_plugin` library has its own crate (minor release)

`cargo build -p copperpour` no longer builds the `copperpour_plugin` shared library.
Build it with `cargo build -p copperpour-plugin`; its file name, location and exported
functions (`kicad_plugin_init`, `kicad_plugin_version`, `kicad_plugin_shutdown`) are
unchanged. Rust code that linked it as the `copperpour_plugin` library of the
`copperpour` package now uses that package's `copperpour_embedded` library.

Release archives and KiCad packages do not contain this library, so installs are not
affected.
