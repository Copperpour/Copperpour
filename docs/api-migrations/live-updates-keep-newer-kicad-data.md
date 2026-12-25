### Live PCB edits keep data only a newer KiCad has, or refuse (patch release)

A live edit sends the whole item back to KiCad. Copperpour dropped the fields its KiCad
10.0.8 protocol does not know, so on KiCad 11 a moved or edited item lost its custom
properties, copper thieving settings and `fp_ellipse` graphics
([#1899](https://github.com/Copperpour/Copperpour/issues/1899)). Every tool that updates
board items in a running PCB Editor now does one of two things:

- Custom properties, copper thieving settings, text box borders, line endings, simulation
  settings and footprint heights go back unchanged.
- Any other data it cannot read, such as an ellipse in a footprint being moved, refuses
  the edit: the `UpdateItems` request is not sent. Most tools answer `plan_blocked`. The
  message names the item and the protocol field. Make that edit in KiCad.

A commit that created or staged something before the refusal, as a schematic sync can, is
dropped. If KiCad does not confirm the drop, the tool answers
`mutation_outcome_uncertain`: inspect the board before retrying.

An update that would remove or replace a footprint graphic, pad or text holding such data
is refused too. `flip_component` is not affected, because KiCad does the flip itself.
Arguments and response fields do not change, and neither do edits on KiCad 10.
