### `update_pcb_from_schematic` carries exclude from position files (minor release)

`update_pcb_from_schematic` now sets a footprint's exclude from position files
from its symbol, as KiCad's Update PCB from Schematic does, beside DNP and
exclude from BOM. A footprint that differs from its symbol only in this flag is
planned as an update, and each planned `add` and `update` lists
`exclude_from_pos_files` next to `dnp` and `exclude_from_bom`. On a board synced
by an earlier version, the next dry run plans an update for every footprint
whose symbol has `in_pos_files no` but whose footprint lacks the flag, or the
other way round.

A multi-unit symbol whose units disagree on `in_pos_files` is refused like one
whose units disagree on board, BOM or DNP. `edit_component`'s warning about a
linked footprint now names `exclude_from_pos_files` too, since the next sync
sets it from the symbol again.
