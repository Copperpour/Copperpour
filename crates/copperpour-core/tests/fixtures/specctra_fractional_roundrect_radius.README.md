# Fractional roundrect radii (#1936)

The board starts with `specctra_two_resistors.kicad_pcb`. KiCad 10.0.9's
`pcbnew` sets both R1 pads to 1 x 1 mm roundrects with radius ratios
0.2502 and 0.2507, then saves the board. The generator runs
`kicad-cli pcb upgrade --force` and exports the saved board with
`pcbnew.ExportSpecctraDSN`. Only the root DSN output path is normalized
to `board.dsn`.

Run `specctra_fractional_roundrect_radius.generate.py` with KiCad's Python
and set `KICAD_CLI` to the KiCad CLI path if it is not on PATH.

The native DSN names the two padstacks with radii of 250.200000 and
250.700000 µm. Both truncate to 250 µm.
