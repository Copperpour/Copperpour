# Legacy footprint values

`legacy_values.kicad_pcb` is a byte-for-byte copy of [KiCad's issue12831 board]
from tag `7.0.11` ([GPL-3.0-or-later]). PCB Editor saved it in format `20221018`
with `(generator pcbnew)`. SHA-256:
`75771b1b31a0e3b890f37135f670f3607f59686cf715cadb0259e478670ac5ed`.

The board stores both reference and value in `fp_text` alongside other properties.
`kicad-cli pcb export pos --format csv -o parts.csv legacy_values.kicad_pcb`
with KiCad 10.0.9 lists C35 as `1µ` and C37 as `10N`. Only C35 has a value that
`score_placement` checks for decoupling. The other two footprints are L1 and L6,
so there is no IC to pair it with.

[KiCad's issue12831 board]: https://github.com/KiCad/kicad-source-mirror/blob/7.0.11/qa/data/pcbnew/issue12831.kicad_pcb
[GPL-3.0-or-later]: https://github.com/KiCad/kicad-source-mirror/blob/7.0.11/LICENSE.README
