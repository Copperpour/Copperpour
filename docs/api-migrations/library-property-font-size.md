### Library footprint fields keep a non-square font's width and height (patch release)

`place_component` over live KiCad IPC, `update_pcb_from_schematic` and
`update_footprints_from_library` read a library footprint's properties with their
font. They took KiCad's `(size height width)` as width, then height, so a field
whose font is not square reached the board with the two swapped. They now place
it as KiCad does. When the property has no `(thickness …)`, the default stroke
is 0.15 times the width, as before, but now it is the real width.

On a board where an earlier version placed such a footprint, a dry run of
`update_footprints_from_library` reports each custom field placed swapped as a
`metadata` change, and applying it corrects the size. Reference and Value keep
the size they have unless `reset_text_sizes_and_styles` is set. To correct
them, apply the refresh, with that flag for Reference and Value. Datasheet and
Description placed swapped stay that way: no refresh flag changes their size,
so correct them in the PCB Editor. Square fonts, which every stock KiCad
footprint uses, are unchanged.
