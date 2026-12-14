# Specctra fixture: same footprint on both sides (`::1`)

`specctra_same_footprint_both_sides.kicad_pcb` is `specctra_two_resistors.kicad_pcb`
with two copies of KiCad's stock `Package_TO_SOT_SMD:TO-252-2` added by
`specctra_same_footprint_both_sides.generate.py` using KiCad 10.0.8's `pcbnew` API (stock footprints from `KICAD10_FOOTPRINT_DIR`,
else `/usr/share/kicad/footprints`), then re-saved with `kicad-cli pcb upgrade --force`:

- `U1` at `(120, 40)` mm on the front (`F.Cu`), pad 1 on `VCC` and tab (pad 2) on `GND`;
- `U2` at `(118, 60)` mm, pad 1 on `VCC` and tab (pad 2) on `GND`, then flipped
  left/right (`pcbnew.FLIP_DIRECTION_LEFT_RIGHT`, `B.Cu`).

`specctra_same_footprint_both_sides.native-kicad-10.dsn` was exported from that board by
KiCad 10.0.8's `pcbnew.ExportSpecctraDSN`. Only the absolute output path in the root
`(pcb ...)` atom was normalized to `board.dsn`. KiCad names the front image `"TO-252-2"`
and the flipped bottom image `"TO-252-2::1"`.

`specctra_same_footprint_both_sides.native-kicad-10.freerouting-2.6.0.ses` is
Freerouting 2.6.0's unedited output produced through Copperpour's `route_specctra_dsn`
tool (`max_passes: 2`, `optimizer_enabled: false`) using the `freerouting/freerouting`
v2.6.0 release JAR (SHA-256
`a2929fe37767a71d119f52ac99a1615a9aa2b0538742fa514ddafd72a7785729`) on OpenJDK 25.0.5.1.
Unlike Freerouting 2.5.0 (which collapsed both placements under `"TO-252-2"`),
Freerouting 2.6.0 (`freerouting/freerouting#953`) preserves `(component "TO-252-2" (place
U1 ...))` and `(component "TO-252-2::1" (place U2 ...))`, reporting `COMPLETED`,
`0 unrouted, 0 violations`, 14 wires (9 on `F.Cu`, 5 on `B.Cu`) and 4 vias.

`specctra_same_footprint_both_sides.native-kicad-10.applied.kicad_pcb` is KiCad 10.0.8's
own import of that session into a copy of `specctra_same_footprint_both_sides.kicad_pcb`
via `pcbnew.ImportSpecctraSES` followed by `pcbnew.SaveBoard`, containing 23 track
segments and 4 vias (27 created copper items total): the geometry, layer, drill/size, and
net oracle for the served `apply_specctra_ses` test. `kicad-cli pcb drc --severity-all`
(10.0.8) reports 6 unconnected items before import and 0 after, 0 DRC errors, and the same
two pre-existing `lib_footprint_issues` warnings for `R_0402` on both.

| File | SHA-256 |
|---|---|
| `specctra_same_footprint_both_sides.generate.py` | `0cb651e71feaa64e19dc94acf144c8a63e035669bcde8908d78f3e2a697b139c` |
| `specctra_same_footprint_both_sides.kicad_pcb` | `25017919958e72870f1edf98e650c6ae5e72fbe27da5a59dd80586b68bd17b10` |
| `specctra_same_footprint_both_sides.native-kicad-10.dsn` | `54f595fddfe70525fc92f38299a05bab4f92405019b7723c29521320824f5bc0` |
| `specctra_same_footprint_both_sides.native-kicad-10.freerouting-2.6.0.ses` | `47a813cacdd37aa3c71e3a6905cd9ddd712bc07f31c2acd6e84cbf2c8df795d0` |
| `specctra_same_footprint_both_sides.native-kicad-10.applied.kicad_pcb` | `290ef419b6a564f922b2b459600e26367f687219a12b5efe98041c4dac6471cf` |
