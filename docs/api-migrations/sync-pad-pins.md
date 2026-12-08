### `update_pcb_from_schematic` sets each pad's pin function and type (patch release)

The sync now gives each pad of a footprint it adds or updates the pin function and
electrical type of its schematic pin, from the exported netlist, as KiCad's Update PCB
does ([#895](https://github.com/Copperpour/Copperpour/issues/895)). A pad no pin has
gets neither.

- A footprint whose pads' pins are missing or differ from the netlist's is planned as an
  update. Footprints an earlier sync placed have none, so the next sync of such a board
  plans an update for each of them.
- Each planned `add` change has a `pad_pins` object, by pad number, of every pin its pads
  receive, each `{pin_function, pin_type}`; `pin_type` is spelled as the netlist spells
  it, such as `input` or `passive+no_connect`. Each `update` lists only the pads whose
  pin changes; an empty pin clears one.
- A replaced footprint's pads take the netlist's pins, not the old pads'.
- A footprint that owns groups, reference points or variants and differs only in its
  pads' pins is left out with a `footprint_sheet_not_updated` note, as one that differs
  only in its sheet is.
