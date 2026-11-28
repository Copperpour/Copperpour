### The Specctra round trip accepts SMD pads on the far side of their footprint (minor release)

`export_specctra_dsn` used to refuse an SMD pad on the outer copper layer
opposite its footprint with `unsupported SMD pad <ref>-<number>: copper
layers are [F.Cu]`. An example is the anchor pad under a bottom-side
connector, which reinforced connector footprints stitch through the board.
Such a pad is now exported:

- **The pad itself:** it goes on `B.Cu` in the footprint's front image.
- **Bottom footprints:** placing the image on the back flips the pad onto
  `F.Cu`, just as it flips the footprint's own pads from `F.Cu` onto `B.Cu`.
- **Front footprints:** a pad on `B.Cu` stays on `B.Cu`.

The padstack in the manifest lists `"layers": ["B.Cu"]`. An SMD pad on an
inner layer, or on more than one copper layer, is still refused. The manifest
schema is unchanged by this.
