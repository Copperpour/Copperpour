### `repair_corrupted_footprints` asks KiCad what each footprint's KIID resolves to (patch release)

The repair still counts each footprint's KIID in the saved board, and now also
asks KiCad what the KIID resolves to (`GetItemsById`), as the update itself
will. It refuses with `ambiguous_footprint_kiid` unless the KIID resolves to
that footprint, which catches an empty group or a teardrop zone that a
hand-edited board can load with the footprint's KIID, though the saved board
leaves their KIIDs out. It also refuses a KIID that an item inside another
footprint the same repair sends carries, as KiCad takes that item for the
footprint once it is sent. A text's cross-reference to another footprint's
field, which KiCad stores with that footprint's KIID, does not count.

The message now names the item the KIID resolves to and what to do. Run Tools >
Repair Board in KiCad, which keeps each footprint's KIID and gives the other
items new ones, then retry. It does not renew a footprint field other than
Reference and Value, a point inside a footprint or a table cell: delete such an
item and add it again. KiCad does not let the Datasheet or Description field be
deleted: duplicate the footprint that holds it, which gives the copy's items new
KIIDs, and delete the original.

The diagnostic keeps its code, `reference` and `kiid`; only its message and the
cases it covers change.
