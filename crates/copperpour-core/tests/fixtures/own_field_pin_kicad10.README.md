# Reference crossing its own pin

One stock `Device:R` at `(76.2, 50.8)`, mirrored about X. Its horizontal `R1` Reference
crosses pin 1 below the body; its Value is clear. There are no wires.

Created with Copperpour's `create_schematic`, `add_schematic_component` and
`batch_edit_schematic_components`. KiCad 10.0.8 then wrote the committed bytes with
`kicad-cli sch upgrade --force own_pin.kicad_sch`, then copied unchanged to
`own_field_pin_kicad10.kicad_sch`.

SHA-256: `51e8db6e7dd14f18031fbf5e367fa752c86e4c9a7d898e4d25250835b5a6f14d`.

Run `kicad-cli sch export svg --exclude-drawing-sheet -o ./ own_field_pin_kicad10.kicad_sch`.
In the plot, pin 1 spans `(76.2, 53.34)` to `(76.2, 54.61)` and the `R` crossbar passes
through it at `y = 54.3147`. The Reference ink starts at `y = 53.5732`, below the body
outline's bottom edge at `y = 53.467` with its stroke.
