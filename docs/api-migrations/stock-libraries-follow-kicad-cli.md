### Stock libraries follow the configured `kicad_cli` installation (patch release)

Tools that read KiCad's stock symbols, footprints, or 3D models now search the
installation holding `kicad_cli` first (`share/kicad` beside its `bin` directory, or
`Contents/SharedSupport` inside a macOS app bundle), followed by the known installations
as before. Previously, with KiCad 10.0 and a 10.99 nightly both installed on Windows and
`kicad_cli` set to 10.0, a `${KICAD10_SYMBOL_DIR}` library resolved to the nightly. On
Linux and macOS, libraries in a KiCad installation outside the known paths were not found;
on those systems, a symlinked `kicad-cli` now resolves to the installation it points into.

Exported `KICAD<major>_SYMBOL_DIR`, `_FOOTPRINT_DIR`, `_3DMODEL_DIR`, and `_TEMPLATE_DIR`
variables still take precedence over installation folders. KiCad 11 variables are now read
ahead of 10, 9, and 8, and `search_3d_models` labels files found under
`KICAD11_3DMODEL_DIR` with that variable.

When multiple KiCad versions are installed, set `kicad_cli` to the one you use.
